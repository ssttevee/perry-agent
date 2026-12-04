# Perry design, iteration 9: workspace links and environment settings

Status: plan (2026-12-04). This file adds to `docs/design.md` and `docs/design-v2.md` to `docs/design-v8.md`.

## 1. Goal

The user works on two projects that depend on each other, in two workspaces: Perry and the UI library fabrum. An agent in one workspace must be able to talk to an agent in the other workspace, for example to ask for a change in fabrum or to report a bug back to Perry.

Today all session tools stop at the workspace border: thread links, `read_thread` and delegates work only inside one workspace (`docs/design.md` sections 9.2.1 to 9.2.3).

### Decisions

| Question | Decision |
|---|---|
| What can a session do with a linked workspace? | Send a message to a session there (WI-143), and read and search the transcripts of its sessions (WI-146, section 9). No thread links and no delegates across workspaces. |
| How does the sender find the target? | A list of the sessions of the linked workspaces: id, title, kind, status and last activity. The list has no transcript content. A search over the transcripts finds sessions by their content (section 9). |
| How long does a link stay? | Until a person removes it. There is no expiry. |
| Which direction? | Both ways. One link lets sessions in each workspace message sessions in the other workspace. |
| Who can make or remove a link? | A person with the owner role in both workspaces, or an instance admin. |

## 2. Data

Migration `0143_workspace_links.sql` (additive, `AGENTS.md` "Database migrations"):

```
workspace_links(id, workspace_a, workspace_b, created_by, created_at)
  workspace_a < workspace_b (the IDs as text), UNIQUE(workspace_a, workspace_b)
  ON DELETE CASCADE from workspaces
workspace_messages(id, link_id, from_session_id, to_session_id, sent_by, created_at)
```

- A link is one row for the pair. The order of the IDs makes the pair unique.
- A removed link is deleted. `workspace_messages` keeps the record of the messages (`link_id` becomes `NULL` when the link goes, `ON DELETE SET NULL`). The record is for the rate limit and for a later audit view.
- An archived workspace keeps its links, but no message goes to or from it.

## 3. API

| Route | Right | Result |
|---|---|---|
| `GET /workspaces/{ws}/links` | `View` on `{ws}` | `{items: [{id, workspace: {id, name, slug}, created_by, created_at}]}` |
| `POST /workspaces/{ws}/links` `{workspace_id}` | owner of both, or admin | 201 with the link. 400 `self_link`, 404 for a workspace that the caller cannot see, 409 `already_linked`. |
| `DELETE /workspaces/{ws}/links/{id}` | owner of either workspace, or admin | 204 |

A change sends `workspace_links_changed` to the members of both workspaces, so open settings pages update.

## 4. The tools

The Perry pi extension gets a new part, `docker/runner/pi/perry/workspaces.ts`. It registers two tools for each session with a runner loopback:

- `list_linked_sessions {workspace?: string, limit?: number}`
  - Answer: the linked workspaces, each with its sessions that are not archived, newest activity first. Default limit 30, at most 100 for each workspace.
  - Each session: `id`, `title`, `kind` (`session`, `chat`, `delegate`, `side_chat`, `fork`), `status`, `last_activity_at`, and the project name if it has one.
  - No linked workspace: the answer says so and tells the model that a person can link workspaces in the settings.
- `message_session {session: string, text: string, mode?: "auto" | "follow_up" | "steer"}`
  - `auto` (the default): a normal prompt when the target is idle, a follow-up when it runs.
  - `steer`: a steering message when the target runs, else a normal prompt.
  - The answer is `{delivered: true, status}` or an error with a short reason.

Path of a call: extension → runner loopback (`GET /workspaces/linked-sessions`, `POST /workspaces/message`) → `RunnerRequest::LinkedSessions` / `RunnerRequest::MessageSession` → server. The runner adds the sender session ID. The model cannot choose the sender.

## 5. Delivery

The server checks, in this order:

1. The sender session and the target session exist. The target is not archived. Neither workspace is archived.
2. A link joins the two workspaces. The same workspace is refused (use the tools of section 9.2 of `docs/design.md`).
3. The user: the message is sent for the user who sent the last prompt of the sender session (`session_prompts`), or the owner of the sender session if it has no prompt (a schedule run). That user must have the `UseSessions` right in the target workspace. Else 403 with the text "user X cannot use sessions in workspace Y".
4. The rate limit: at most 20 messages from one sender session in 10 minutes, and at most 60 for each link in 10 minutes. This stops two agents that answer each other without end.

Then the server sends the message to the target session the same way as the prompt route does, with the user of step 3 in `session_prompts`. A stopped target starts first (`ensure_started`). The text that pi gets:

```
Message from session "<title>" (<session id>) in workspace "<workspace name>", sent for <user name>:

<text>

To answer, call message_session with session="<session id>".
```

The message goes in as a `custom_message` with the custom type `perry-workspace-message` (`display: true`) and `details: {from_workspace_id, from_workspace_name, from_session_id, from_title, sent_by}`, so clients can show a label. Pi sends it to the model as a user message. A target that runs gets it as a follow-up or a steer, as for any prompt (design section 9.3).

How the message reaches pi (WI-143): pi has no RPC command for a custom message, and the hook `before_agent_start` does not run for a follow-up or a steer. So the server sends a `prompt` command with the text `/perry-workspace-message <delivery id>` and the key `perry_workspace_message` (the content, the details and `deliver_as`). The runner removes the key and keeps the message. Pi runs the extension command at once, also when the agent runs. The command reads the message from the runner loopback (`GET /context/workspace-message?id=`, one read) and calls `pi.sendMessage` with `triggerTurn: true` and `deliverAs` `steer` or `followUp` when the target runs. So pi has one custom message and no extra user message. The prompt record (`session_prompts`) keeps the content of the message as its text.

### 5.1 Decisions of WI-143

- `details.sent_by` is the object `{id, name}` of the user (the id of the user and the display name). `details.from_title` is a string: "Untitled" when the sender has no title. The types are in `perry-protocol/src/workspace_links.rs` (WI-144).
- The event of a change is `workspace_links_changed {workspace_id}` (`ServerMsg::WorkspaceLinksChanged`), sent to the members of each of the two workspaces. An old client skips it.
- Errors of `message_session` (runner response codes): `not_found` (a session), `conflict` (an archived target or workspace), `invalid_request` (empty or long text, the same workspace), `forbidden` (no link, or the user cannot use sessions in the target workspace) and `rate_limited`. The text is at most 100 KiB.
- The server records the message before the send (the record is the count, and SQLite makes the check and the record one step). A send that fails removes the record again. A lost answer after pi took the message can also remove it, so the count can be low by one in that case.
- `mode` `follow_up` works as `auto`. A target is running when its status is `running` or `waiting_ui`. The status that the answer shows is the status of the target before the message.
- A target of an old runner (no command-key support or an old extension) shows the line `/perry-workspace-message <id>` as a plain prompt. Both ends of a message must be new. The sender side is off in an old workspace (no loopback routes).
- The list shows sessions that are not archived, for the linked workspaces that are not archived. An archived workspace of the sender gives an empty list.

## 6. Clients

- Settings > workspace > "Linked workspaces": the list of links, "Link a workspace" (a list of the workspaces where the user is an owner, or all for an admin) and "Remove" with a confirm.
- The transcript shows a `perry-workspace-message` with a header "From <workspace> / <session title>". A click on the header opens the sender session if the user can view it.

## 7. Compatibility

- An old runner has no loopback routes and an old extension has no tools: the feature is off in that workspace. The server routes are new.
- An old client does not show the settings page. It shows the message as a normal custom message.
- The migration only adds tables.

## 8. Work items

| Item | Content |
|---|---|
| WI-143 | Server: the tables, the routes, the rights, the two runner requests, the delivery and the rate limit. Runner: the loopback routes. Extension: `workspaces.ts` with the two tools. Tests. |
| WI-144 | Client core: the link API and the event. UI: the settings page and the label of a workspace message in the transcript. Tests. |
| WI-146 | Read and search across linked workspaces (section 9): the readable set of `read_thread`, the search mode of `read_thread` (`query`, `workspace`), the server requests and the runner search. Tests. |
| WI-147 | Thread links across workspaces, server and tools (section 10). Depends on WI-146. |
| WI-148 | Thread links across workspaces, the link picker and the chips in the clients (section 10). |
| WI-149 | Environment settings: data, API, merge, expansion and the delivery to the workspace containers and the executors (section 11). |
| WI-150 | Environment settings: the Instance and the workspace pages in the clients (section 11). |

WI-143 and WI-144 can run at the same time. The API of section 3 and the message format of section 5 are the contract between them.

## 9. Read and search (WI-146)

Decision of the user (2026-12-04): agents in linked workspaces must be able to read and search the transcripts of each other.

### 9.1 Where the data is

The session files of a workspace are in its own workspace container (`<ws_root>/sessions`). The runner of workspace A cannot read the files of workspace B. So each read or search goes through the server to the runner of the workspace that has the session:

```
extension (A) -> runner A loopback -> RunnerRequest (A) -> server -> ServerToRunner request -> runner B -> answer back
```

The runner of B reads the session file directly. It does not start pi, so a read or a search never wakes a stopped session or changes it.

### 9.2 The tools

- `read_thread` gets linked sessions too. Its readable set (`docs/design.md` section 9.2.3) adds each session that is not archived in a linked workspace that is not archived. The thread argument takes the id of such a session. The answer has the same form (items newest first, positions, `next_before`) and names the workspace. List mode (`read_thread` without `thread`) stays for the own workspace; `list_linked_sessions` lists the linked ones.
- Search is a mode of `read_thread`, not a new tool (decision of the user, 2026-12-04: fewer tools for the model). New parameters: `query?: string` and `workspace?: string`. With `query`, `read_thread` searches and gives hits instead of items:
  - `read_thread {query}` searches the own workspace and all linked workspaces. `read_thread {query, workspace}` searches one workspace (`workspace`: an id, a slug or "own"). `read_thread {query, thread}` searches one thread.
  - `limit` counts hits in search mode. `before` and `max_chars_per_item` do not apply to search mode.
  - The query: words, each word must be in the item (no case, no accents), or a phrase in double quotes. No regular expressions.
  - Items: user messages, assistant text, the tool calls and the tool results (each result cut to its first 20,000 characters for the search). Thinking blocks and images are not searched.
  - The answer: at most `limit` hits (default 20, at most 50), newest first: `workspace`, `thread` (id and title), `position` (the same position that `read_thread` uses, so the model can read around the hit), `role`, `timestamp` and a snippet of up to 300 characters around the first match.
  - A search of one workspace stops after 5 seconds and says that the answer is not complete.

### 9.3 Rights

The user is the same as for a message (section 5, step 3): the user who sent the last prompt of the asking session. That user needs the `View` right in the workspace that has the session. A search of a linked workspace where the user has no `View` right skips that workspace and says so. A read gives 403.

### 9.4 Limits

- At most 30 reads and searches across workspaces from one session in one minute.
- A runner that does not know the new requests answers `unsupported`. The tool then says that the other workspace must update.
- The archived sessions of a linked workspace are not read or searched. The own archived sessions follow the rules of `read_thread` as before.

### 9.5 Decisions of WI-146

Messages (`perry-protocol/src/runner.rs`, all additive):

- Runner to server: `RunnerRequest::ReadLinkedThread {session_id, thread_id, before?, limit?, max_chars_per_item?}` answers `LinkedThreadPage {page}`. `RunnerRequest::SearchThreads {session_id, query, workspace?, thread?, limit?}` answers `ThreadSearch {hits, notes}`.
- Server to runner: `ServerToRunner::ReadThreadFile {id, file, status, before?, limit?, max_chars_per_item?}` answers `ThreadFileResult {page}`. `ServerToRunner::SearchThreadFiles {id, query, files, limit}` answers `ThreadFilesSearchResult {hits, incomplete}`.
- The server names the files from its database (`sessions.pi_session_file`). The runner reads a file only when `inside_session_dir` accepts it: no `..` part, and a link must end inside `<ws_root>/sessions`. The model gives no path.
- An old runner answers `unsupported` to the two new server requests. A read fails with the HTTP status 501 and a text that names the workspace and says that it must update. A search gives a note with the code `unsupported`. An old server cannot answer the two new runner requests, so a read of an id outside the readable set fails with a server error.

Read:

- The runner of the asking session sends `ReadLinkedThread` for each id that is not in its readable set. The id of the same workspace gets 403 with the hint of list mode.
- The checks run in this order: the sessions exist (404), neither workspace is archived (409), a link joins the workspaces (403), the target is not archived (409), the user has `View` in the workspace of the target (403), and the rate limit (429).
- The page is the page of `read_thread`, with `thread.relation` set to `linked_workspace` and `thread.workspace` set (`id`, `name`, `slug`). A target without a session file, or with a missing file, has `no_transcript`.
- The runner reads the file, not a live process. A running target can miss its newest items, and the text says so. `live` is `false`.

Search:

- The scope without `workspace` and `thread` is the own workspace and each linked workspace that is not archived. `workspace` takes `own`, an id, a slug or a name (no case). A name that matches no workspace in scope gives 404.
- `thread` takes an id or `parent`. A thread of the own workspace needs no relation to the asking session (WI-151, section 9.6; `parent` needs a parent, else 403). A thread of a linked workspace must not be archived (409), and the link must exist (403). The user needs `View` there (403). If `workspace` is also set, it must name the workspace of the thread (400).
- (Replaced by WI-151, section 9.6: the own search covers all sessions that are not archived.) The own search covered the readable set of the asking session (`docs/design.md` section 9.2.3), archived threads too. Reason: each hit must be a thread that `read_thread` can open, and the model cannot widen the set. So the own search finds nothing in a session that has no parent, no child and no link. Open decision for the user: to search all sessions of the own workspace, `read_thread` must also read them (a change of the rule of the readable set).
- The search of a linked workspace covers the sessions that are not archived and have a session file, the newest by last activity, at most 300. The server reads up to 1200 rows to find them. A note says when more sessions can exist.
- The asking session is left out of a broad search (WI-151). `thread` can name it.
- The user who has no `View` right in a linked workspace gets a note with the code `forbidden` for that workspace, and the runner of it is not asked.
- The server sends one request to the runner of each workspace at the same time and waits 5 seconds for each. The runner stops after 3.5 seconds, also in the middle of a large file, and sets `incomplete`. Notes: `timeout`, `unsupported`, `incomplete`, `failed` and `forbidden`. The hits of the other workspaces stay.
- A query has at most 500 characters and 16 terms. An open quote and an empty query give 400. The server checks the query with the parser of the runner (`thread_search::parse_query`) before it asks any runner, so a bad query fails also when no file is searched.
- A word is a text in an item, also inside a longer word. A phrase must be in the item in this order. Both go through the same fold: decompose (NFD), drop the combining marks, lower case, and one space for each run of white space.
- The runner searches the items that `read_thread` shows, so a position is the position of the read mode (`side_chat::items_of`). A custom message, a thinking block and an image are not items. A read with `before` = position + 1 and `limit` 1 gives the item of the hit.
- A hit has a snippet of at most 300 characters from the original text, with `...` at a cut side. Hits are sorted by time, newest first. A hit without a time comes last. Ties go by thread id and then by the higher position.

Limits:

- The rate limit is in the memory of the server: a sliding window of 60 seconds with at most 30 calls for each asking session. A read of a linked thread and each search count, after the other checks pass. A restart of the server clears the counts. The server test sets the 5 seconds with `AppState::linked_read.set_timeout`.
- The own search goes through the server and the runner of the own workspace in the same way. So an old runner of the own workspace also gives a note.

### 9.6 The own workspace (WI-151)

Decision of the user (2026-12-04): `read_thread` reads and searches every session of the own workspace that the user can view (the user of section 9.3), as it does for a linked workspace. The old readable set (the parent chain, the children, the linked threads) no longer limits the reads of the own workspace. The model still cannot choose the user. Archived sessions of the own workspace stay readable as before (`read_thread` read archived children and links already); search skips archived sessions unless the `thread` argument names one.

Decisions of WI-151:

- Read: `ReadLinkedThread` now also accepts a session of the own workspace. The checks run in this order: the sessions and workspaces exist (404). For another workspace: not archived (409), the link (403), the target not archived (409). Then the `View` right of the user of the last prompt (403), then the rate limit (429). For the own workspace the link and the archive checks do not apply, so an archived session and a session of an archived own workspace can be read. The page has `thread.relation` `workspace` and the workspace.
- Search: the own workspace is searched like a linked workspace: sessions that are not archived and have a file, newest first, at most 300, with the same `cut` note. The asking session is left out of a broad search (the model has its context). `thread` names any session of the own workspace, archived too, and the asking session too. `parent` still needs a parent (403). A user without `View` in the own workspace gets a `forbidden` note, and a named thread gives 403.
- Wire: no new message. `ReadableThreads` stays for list mode and for an old runner. A new runner with an old server gets 403 for an unrelated own session (the old rule), and it does not read it locally. An old runner with a new server sends an unrelated id to the server, so it works.
- Tool text: list mode says that any session of the workspace can be read by its id and that search finds sessions.
- Open decision: a related thread (parent, child, link) is still read by the runner from its live process, without a new `View` check at that read. Only the unrelated sessions and the linked workspaces get the check at each read. Reason: the live read shows the newest items of a running thread, and an old runner does it anyway. A user who lost the `View` right can still read a related thread of the own workspace until the link or the session is removed. To close this, the runner would send each read to the server and lose the live read.

## 10. Thread links across workspaces (WI-147, WI-148)

Decision of the user (2026-12-04): a prompt can link a thread of a linked workspace, as it can link a thread of its own workspace (`docs/design.md` section 9.2.3).

### 10.1 Request and checks

- The request stays `links: [session_id]` (the prompt, the new session and the new chat requests).
- For each target the server checks, in this order: the user who sends the prompt can view the target (`View` right in the workspace of the target, else 404); the target is in the same workspace, or in a workspace that a link joins to the workspace of the session and that is not archived (else 400 `not_linked`); the other rules of section 9.2.3 stay (not the session itself, at most 20 links, only a normal prompt).

### 10.2 Storage and view

- `session_links` does not change. `target_session_id` can be a session of another workspace.
- A workspace link that a person removes later does not delete the rows. The readable set checks the workspace link at each read (section 10.3), so such a target becomes unreadable for the model.
- `Session.links` entries get two optional fields, `workspace_id` and `workspace_name`, set only for a target in another workspace. An old client ignores them.

### 10.3 Delivery and the read

- The context of the prompt (`perry_thread_links`) gets the same two fields for each target in another workspace. The text of the link message for the model names the workspace and keeps the hint `Use the read_thread tool with thread="<id>"`.
- The readable set (section 9.2.3) adds each linked target in another workspace while the two workspaces are linked and neither is archived. `read_thread` reads it through the path of section 9.1 (the runner of the other workspace reads the file). The rights of section 9.3 apply to each read: the user of the asking session must have the `View` right there.


### 10.4 Clients

- The link picker of the prompt box lists the threads of the own workspace and of each linked workspace where the user has the `View` right, grouped by workspace (the own workspace first). It uses `GET /workspaces/{ws}/links` and the session list of each linked workspace.
- A chip of a target in another workspace shows "<workspace> / <title>". A click opens the thread if the client can show it.
- An old server answers 400 for a target in another workspace. The client shows the error text of the server.

### 10.5 Decisions of WI-147

- `check_links` (`api/links.rs`) runs the checks in the order of section 10.1: the `View` right (404, also when no link exists), then the workspace link (400 `not_linked`). The error code `not_linked` is the same for a missing link and for an archived workspace on either side. The message tells which rule failed in general terms.
- `ThreadInfo` (`perry-protocol/src/runner.rs`) gets the optional fields `workspace_id` and `workspace_name`, with `skip_serializing_if`. `ThreadLinksContext` carries them to the runner and the extension. `begin_delivery` and `links_view` set them only when the target is in a workspace other than the workspace of the session. The name is the current name of the workspace.
- `ReadableThreads` does not list the targets in other workspaces. Reason: its entries carry local session file paths and the runner reads them as local. The WI-146 path (`ReadLinkedThread`) already decides each read from the database at that time. So a removed workspace link, an archived workspace, an archived target or a lost `View` right stop the read without a change of the row. The rule "the set adds the linked targets" of section 10.3 is met by that path. A target in another workspace that is archived can be linked, but it cannot be read until it is restored (section 9.4).
- The user for the read is the user of the last prompt (section 9.3), not the user who made the link. A later prompt of a user without `View` in the other workspace makes the read fail with 403.
- `links.ts` names the workspace for each such link and keeps the hint `Use the read_thread tool with thread="<id>"` in the same line.
- An old server answers 400 to a target in another workspace (the old text). An old runner or extension drops the new fields and gives the model the old text without the workspace name. The read still works.
- Open decision: `Session.links` shows the id, the title and the workspace name of a target in another workspace to each viewer of the session, also to a user who has no `View` right in that workspace, and after a person removed the workspace link. The link message in the transcript shows the same kind of data to the same viewers, but with the values of the time of the prompt. The view shows the current values, so a later rename of the thread or the workspace shows new text to such a viewer. To hide it, the view needs the viewer, and `session_updated` events have none. Not done.
- Open: list mode of `read_thread` does not show linked targets of other workspaces. The model gets them in the link message and reads them by id.

## 11. Environment settings (WI-149, WI-150)

Decisions of the user (2026-12-04):

- Perry has environment variable settings at two levels: the instance and the workspace. A workspace inherits the instance values and can override them.
- An instance value can hold the token `{WORKSPACE}`. Perry replaces it with the workspace.
- A value can refer to a variable of the place where it runs with `${NAME}`. The place expands it: the workspace container, or the executor (each executor has its own paths).
- Perry sets only one default: `XDG_CACHE_HOME=${PERRY_CACHE_DIR}/xdg` at the instance level. Perry sets no variable for one language or one tool (no `CARGO_HOME`, `ZIG_GLOBAL_CACHE_DIR`, `npm_config_cache` and so on). A user adds those in the settings when a project needs them.

### 11.1 Data

Migration `0149_env_settings.sql` (additive):

```
env_settings(id, workspace_id NULL, name, value NULL, unset INTEGER NOT NULL DEFAULT 0,
             updated_by, updated_at)
  UNIQUE(workspace_id, name)   -- workspace_id NULL: the instance level
```

- The migration adds the instance row `XDG_CACHE_HOME = ${PERRY_CACHE_DIR}/xdg`. An admin can change or delete it.
- A name matches `^[A-Za-z_][A-Za-z0-9_]{0,127}$`. Perry refuses the names that it owns or that break the runner: `PERRY_*`, `PI_*`, `PATH`, `HOME`, `USER`, `SHELL`, `PWD`. A value has at most 4 KiB. A level has at most 200 variables.
- A workspace row with `unset = 1` removes the instance variable of the same name for that workspace.
- The values are not secrets. Members who can view the workspace can read them. Keys and tokens stay on the Secrets page.

### 11.2 The effective environment of a workspace

1. Start with the instance rows. Apply the workspace rows by name: a value replaces the instance value, `unset` removes it.
2. Replace `{WORKSPACE}` with the ID of the workspace (in instance and workspace values). The ID is stable and safe in a path. `{{WORKSPACE}}` gives the literal text.
3. Leave `${NAME}` as it is. The target expands it (section 11.3).

### 11.3 Expansion at the target

- The workspace container: Perry sets `PERRY_CACHE_DIR=/ws/cache` (a folder on the workspace volume, so it stays when the container is made again). The runner expands `${NAME}` with the environment of the runner process and the Perry variables (`PERRY_CACHE_DIR`), not with other settings, so the order of the settings does not matter. An unknown name becomes empty, with a warning in the runner log. `$${` gives a literal `${`.
- An executor: the server sends the effective environment with each command. The executor expands `${NAME}` with its own environment and `PERRY_CACHE_DIR` (`<root>/cache/<workspace id>`, as now). Then the `[env]` table of `config.toml` applies and wins, as now, so a machine can still correct a value. On Windows, the executor writes the path with forward slashes, as `scripts/check-all.sh` does for `PERRY_CACHE_DIR`.

### 11.4 Where the environment applies

- The workspace container: each new pi process (sessions, delegates, side chats and the short pi process), each new terminal and each command that the runner starts for a session. It does not apply to the runner process itself or to git operations of Perry.
- A change: the server pushes the effective environment to the runner with the config (as the layers). The runner marks the idle pi processes stale (WI-140): the next command restarts them with the new environment. A running turn is not cut. Open terminals keep their environment; a new terminal gets the new one.
- An executor: each `run_on` command and each terminal of an executor.

### 11.5 API

| Route | Right | Result |
|---|---|---|
| `GET /config/global/env` | admin | `{items: [{name, value}], revision}` |
| `PUT /config/global/env` `{items, revision}` | admin | the new list. 409 when the revision is old. |
| `GET /workspaces/{ws}/env` | `View` | `{items: [{name, value?, unset}], inherited: [{name, value}], effective: [{name, value, source}], revision}`. `source` is `instance` or `workspace`. `inherited` is the instance list after `{WORKSPACE}`. |
| `PUT /workspaces/{ws}/env` `{items, revision}` | owner or admin | the new list. 409 when the revision is old. |

Errors: 400 `invalid_name`, `reserved_name`, `value_too_long`, `too_many`. A change pushes the environment to the runners (all runners for the instance level).

### 11.6 Clients (WI-150)

- Settings > Instance > Environment: a table of name and value, add, change, delete. A note explains `{WORKSPACE}` and `${NAME}`.
- Settings > workspace > Environment: the inherited variables (read-only rows with "Override" and "Unset"), the own variables, and the effective result with the source of each value.

### 11.7 The dev image

`docker/workspace-dev/Dockerfile` sets `CARGO_HOME`, `SCCACHE_DIR`, `SCCACHE_CACHE_SIZE`, `RUSTC_WRAPPER` and `CARGO_INCREMENTAL`. These are tool variables, so they move out of the image into the docs: `docs/dev-with-perry.md` shows them as workspace settings for a Perry development workspace (for example `CARGO_HOME=${PERRY_CACHE_DIR}/cargo`). The image keeps the tools.

### 11.8 Decisions of the implementation (WI-149)

- Revisions: each level has its own revision, in `env_revisions` (`instance` or the workspace id). A save adds 1. An empty list keeps the number, so a revision never goes back. A change of the instance level does not change the revision of a workspace, so a workspace page that is open does not get a 409 because of an instance change. The conflict answer is 409 with the code `revision_conflict`. The check, the swap of the rows and the new revision are one `BEGIN IMMEDIATE` transaction.
- A `PUT` replaces the whole list of the level. A list that has a name two times, an `unset` row with a value, or a value row without a value gets 400 `invalid_request`. An `unset` row at the instance level is refused by the database too.
- The new right `ManageEnv` is for the workspace owner (instance admins can always). Editors can read, but not write: a variable can change the behavior of every command of the workspace.
- Wire (compatible in all four directions): `sync_config` has the optional field `env` (absent: keep the old map; empty map: clear it). `exec_start` and `terminal_open` have `env` with a default (an empty map is not sent). An old peer ignores the field.
- The runner sets `PERRY_CACHE_DIR` to `<ws root>/cache`, which is `/ws/cache` in the container, and makes the folder. Before the first push a runner has an empty map and still sets `PERRY_CACHE_DIR`.
- Order in a pi process: the settings, then the environment that the server gave with `start_session`, then the runner variables (agent dir, git helper), then the delegate variables. A setting never changes a name that the runner already sets. The names of `PERRY_*` and `PI_*` are dropped.
- The executor terminal now gets `PERRY_CACHE_DIR` too (before, only a command got it), so `${PERRY_CACHE_DIR}` works in a terminal. The `[env]` table still wins over the settings.
- The short pi processes (model list, slash commands) get the settings too, because a provider can use a variable. A change of the settings clears their caches (the push already does).
- Not done: the settings of a runner or executor that is offline are not queued. A runner gets the map at the next connect (the connect hook pushes the full state). An executor gets the map with the next command or terminal.
- Not done: the page (WI-150). `extensions.rs` (the discovery with `node`) does not get the settings.
- Review fixes: the reserved-name check ignores ASCII case (`Path` is `PATH` on Windows). A value with a NUL character is refused with 400 `invalid_request`. The rows and the revision of a level are read with one statement, so a read never pairs old rows with a new revision. The executor gives the child `PERRY_CACHE_DIR` with forward slashes on Windows, as it does for `${PERRY_CACHE_DIR}`.
- Shared types: WI-150 added its own `env_settings.rs` to `main`. The merge kept one file: the WI-149 file, which has the same types, the name `WorkspaceEnvVar` of WI-150, `serde(default)` on `inherited` and `effective`, and also the name rules, `expand`, the limits and the code `revision_conflict`.
- Client event: `ServerMsg::EnvSettingsChanged { workspace_id }` (`None` for the instance level). The server sends it after a successful `PUT`: to the connections that watch the workspace for a workspace change, to all connections for an instance change (it changes the inherited values of every workspace). An older client skips it. `perry-client-core` turns it into `Change::EnvSettings(server, workspace)`. The settings pages do not use it yet (follow-up).

## 12. Files and new sessions in a linked workspace (WI-154, WI-155)

Decisions of the user (2026-12-04):

| Question | Decision |
|---|---|
| Which files can a session read in a linked workspace? | The worktree of each session there (with its changes that are not committed), and the main checkout of each project. Read only. |
| Which tool? | Parameters of `read_thread`, not a new tool. |
| Can a session start a session in a linked workspace? | Yes. `message_session` with a project and no session starts a new top-level session there. |

### 12.1 File reads (WI-154)

New parameters of `read_thread`: `path?: string`, `project?: string` and `offset?: number`.

- `read_thread {thread, path}`: `path` is relative to the worktree of the thread. A delegate or a side chat uses the worktree of its parent. A thread without a worktree (a chat) gives 409 `no_worktree`.
- `read_thread {project, path}`: `path` is relative to the main checkout of the project. `project` takes an id, or a name with `workspace`. A name that matches more than one project gives 409.
- A directory gives a list: name, kind (`file`, `dir`, `link`) and size. At most 500 entries, with a note when there are more.
- A file gives its text, with line numbers, from line `offset` (default 1) for `limit` lines (default 400, at most 2000), and at most 256 KiB. The answer has the total number of lines and `next_offset` when more lines follow. A binary file gives a short note, no content.
- `read_thread {thread or project, path, query}` searches the files under `path` (`""` or `"."` is the root). Without `path`, `query` keeps its meaning of section 9 (a transcript search). A file search uses the same words and phrases as a transcript search, line by line. It skips `.git`, the files that `.gitignore` names, binary files and files over 1 MiB. Hits: path, line number and the line (at most 300 characters). At most `limit` hits (default 50, at most 200). The search stops after 3.5 seconds and says that the answer is not complete.
- Rules for `path`: relative, no `..` part, no NUL. A link must end inside the root. A path outside the root gives 400.
- The own workspace: the same parameters work. The runner of the own workspace answers without the server. The tool text tells the model that its normal file tools are better for its own worktree.
- Rights and limits: as section 9.3 and 9.4. The user of the last prompt needs `View` in the workspace of the files. File reads and searches count in the same rate limit (30 for each minute).
- Path of a call: as section 9.1. The server names the root (from its database: the worktree of the session, or the checkout of the project). The model gives only the relative path. An old runner answers `unsupported`.

Decisions of WI-154:

Messages (`perry-protocol/src/runner.rs`, all additive):

- Runner to server: `RunnerRequest::ReadWorkspaceFiles {session_id, thread?, project?, workspace?, path, query?, offset?, limit?}` answers `WorkspaceFiles {result}`. Loopback route: `GET /threads/files`. `path` is always sent, and `""` is the root.
- Server to runner: `ServerToRunner::ReadWorkspaceFiles {id, root, path, query?, offset?, limit?}` answers `WorkspaceFilesResult {id, result}`. An old runner answers `unsupported`, and the model gets 501 with the text that the workspace must update.
- The own workspace uses the same route. The text above says that the runner answers without the server, but the right of the user (the user of the last prompt) and the shared rate limit are in the database and in the memory of the server. So the server decides, and it sends the root to the runner of the own workspace. The runner does not need a copy of the rights and the counts.

Server (`api/linked_read.rs`, `read_workspace_files`):

- The checks run in this order: the parameters (400): exactly one of `thread` and `project`, `workspace` only with `project`, a relative `path`, a valid `query`, no `offset` with `query`. Then the sessions, the project and the workspaces exist (404). Then the link and the archive rules of section 9.5 (403, 409): for a linked workspace the thread or project must not be archived; the own workspace needs no link and can be archived. Then `View` for the user of the last prompt (403). Then the worktree (409 `no_worktree`). Then the rate limit (429). `no_worktree` comes after `View`, so a user without the right cannot learn if a worktree exists.
- Root of a thread: the worktree path (`worktrees.path`) of the session. A session with a parent (a delegate or a side chat) uses the worktree of its parent. A chat, a session in the checkout and a removed worktree give 409 with the text `no_worktree`. The server does not use `sessions.cwd`.
- Root of a project: `projects.path`. `project` is first tried as an id. Else it is a name or a slug (no case) among the projects that are not archived in the workspaces in scope: the own workspace and the linked workspaces that are not archived, or only the workspace that `workspace` names (`own`, an id, a slug or a name). A broad name search skips a workspace where the user has no `View`. A named workspace without `View` gives 403. No match gives 404. More than one gives 409, and the text asks for the id or the workspace. An id with a `workspace` that does not fit gives 400.
- The answer is the result of the runner with three fields added: `workspace` (id, name, slug), `own` and `source` (`kind` `worktree` with the `thread` and `worktree_of`, or `kind` `checkout` with the `project`). The root path is not in the answer.
- File reads and searches count in the same rate limit as the transcript reads and searches (30 for each minute). The wait for the runner is 5 seconds (section 9.5).

Runner (`perry-runner/src/workspace_files.rs`, `daemon/conn.rs`):

- Two checks of the root: the root must be inside `ws_root`, and it must exist (`not_found`). The path has no NUL, no `..`, no root and no prefix. The root and the target are resolved with `canonicalize`, and the target must be inside the resolved root. A link inside the root that ends inside is fine. A path that leads outside gives `invalid_input` (400). A `.` part is ignored.
- Known limit: a link that another process swaps between the check and the open can still lead outside. The agents of a workspace write to the same worktrees, so they can reach these files already. The check stops a link that is there, and a mistake of the model.
- A directory gives `kind: dir` with the entries sorted by name (the kind comes from the link, so a link is not followed), `total_entries` and `truncated`. A directory of 500 entries or less is complete.
- A file gives `kind: file` with `lines` (text of each line, lossy UTF-8), `offset`, `total_lines`, `next_offset` and `size`. The page ends at `limit` lines (default 400, at most 2000) or at 256 KiB of text. The first line of a page is always in it. A line over 256 KiB is cut and ends with ` [line cut]`, so `next_offset` always moves on. `offset` 0 or `limit` 0 gives 400. `total_lines` is `null` when the file is over 64 MiB. A file is binary when its first 8 KiB have a NUL byte (`kind: binary`, no content). Other bad UTF-8 shows as the replacement character.
- A search (`kind: search`) uses `thread_search::parse_query` and the fold of the transcript search, for each line. A hit is `{path, line, text}`, with `text` cut to 300 characters around the match (white space collapsed). Hits are in the order of the walk, sorted by file name. `limit` default 50, at most 200. The walk starts at the root, so the `.gitignore` files above the start path apply (nested files and `!` rules too). The git global file and the files above the root do not apply. A file without `.git` still uses its `.gitignore`. It skips `.git`, binary files, files over 1 MiB (counted in `skipped_large`), and each link and special file. Hidden files are searched. The time limit of 3.5 seconds is checked at each entry and at each 256 lines, so a large file also stops. The answer has `incomplete` for this, and `limit_reached` when `limit` hits were found. The walk uses the crate `ignore` (version 0.4).
- Own-workspace tool text: the tool tells the model to use its normal file tools for its own worktree.

### 12.2 New sessions (WI-155)

New parameters of `message_session`: `project?: string`, `workspace?: string` and `title?: string`. `session` becomes optional.

- `message_session {project, text}` without `session` starts a new top-level session in the project, with `text` as the first prompt. `project` takes an id, or a name with `workspace`. The project must be in a linked workspace that is not archived, or in the own workspace.
- The new session is made as a person makes it in the app: a new worktree of the project with the default branch rules of the workspace, and the default model of the workspace. `title` sets the title. Without `title`, the normal title rules apply.
- The user of the new session is the user of section 9.3 (the user of the last prompt of the asking session). That user needs the right to use sessions in the target workspace (403).
- The first prompt has the same sender note as a message of section 5, so the model of the new session knows which session and workspace started it.
- The answer: `{delivered: true, session: <id>, status}`. The asking model can then message or read the new session.
- Limit: at most 5 new sessions from one asking session in one hour, in addition to the message limits of section 5.
- `workspace_messages` records the start (the new session is `to_session_id`).
- An old server gives a clear error that names the update.

### 12.3 Decisions of the implementation (WI-155)

- Protocol: `RunnerRequest::MessageSession` has `target_session_id` as an option, and the new optional fields `project`, `workspace` and `title`. `RunnerResponse::MessageDelivered` has the optional field `session`. A normal message has the same wire form as before. An old server cannot decode a start, so it does not answer. The runner then adds a hint to update the server. A server that answers a start without `session` gives `unsupported` (501).
- The runner route `POST /workspaces/message` takes `session` or `project`, not both. `workspace` and `title` need `project`. The answer of a start has `session`.
- The server code is `message_or_start` and `start_session` in `api/workspace_links.rs`. The new session comes from `create_session_core` (the code of the app). The mode is `worktree`, the base branch is the default branch of the project, and the model is not set, so pi uses the default model of the generated workspace settings. `title` is cleaned (white space, 120 characters). Without a title, the normal title rules apply.
- Project lookup: the search covers the own workspace and the linked workspaces. `project` is an id, a name or a slug (not case sensitive). `workspace` limits the search. A name without `workspace` that matches more than one project gives 409 `conflict`. A project outside these workspaces gives the same 404 as an unknown id, so a caller cannot test ids. A name in a workspace that is not linked also gives 404.
- Order of the checks: the sender and its workspace, the project, the archive state of the workspace and the project (409), the right of the user (403), then the limits (429).
- Limits: a start counts as one message for the limit of 20 in 10 minutes. It also counts for the link limit of 60, except in the own workspace (no link). The new limit is 5 starts for each sender session in 1 hour. Migration `0155_workspace_session_starts.sql` adds the column `workspace_messages.is_session_start` (default 0) and an index. The check and the record are one `BEGIN IMMEDIATE` transaction. The record comes before the session, with an empty `to_session_id`. The server sets the new session id after the creation.
- Failures: if the creation fails, the server removes the record, so it does not count. If the creation works and a later step fails (the first prompt, the record of the target, or a new check of the project and the right), the session stays, the record stays, and the session gets the status `error` with a create error, as in the app. The error text has the session id, so the asking model does not make a second session.
- A change of the link, the archive state or the right during the creation: the server checks the project, the right, the link and the workspaces again before it sends the first prompt. The session can exist then, but it gets no prompt. The server does not delete it.
- The own workspace works with the same parameters. No link is needed.
