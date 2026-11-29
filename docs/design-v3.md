# Perry: design, iteration 3 (fixes, chats, side chats, backlog)

Status: draft v3.0 (2026-11-29)

This document is the plan for the third iteration. It adds to `docs/design.md` and `docs/design-v2.md`. A work item moves its final decisions into `docs/design.md` when it is done.

## 1. Goals

- Fix the bugs that the user found in the iteration 2 build (section 2).
- Fill the model picker and the thinking level from the model server.
- Add sessions without a project ("chats").
- Add side chats: a second conversation next to a session that starts with the context of the session.
- List the child sessions of a session (delegates and side chats, running and finished).
- Do the iteration 2 follow-ups and the older backlog items that matter for daily use (section 7).

## 2. Bugs from the user and from the browser check

| # | Bug | Cause (known or likely) | Item |
|---|---|---|---|
| 1 | The "x" of a right panel tab shows under the tab, cut off. | The kind icon and the "x" share one slot, but the "x" is not placed over the icon. | WI-043 |
| 2 | The project list of the draft shows "server / workspace / project", which is noise. | The draft lists the projects of all servers. | WI-043 |
| 3 | The model and thinking pickers are free text. | No model list API. | WI-045 |
| 4 | The terminal is black in the light theme. | The terminal view has fixed colors. | WI-043 |
| 5 | Restore of an archived worktree session fails with 409 "the worktree of this session was removed". | Archive removes the worktree; restore does not make it again. | WI-044 |
| 6 | A click on the Working or Settled shelf hangs the app; after a reload the shelf is open. | Unknown. The collapse state is saved (so a reload shows it), then something loops or blocks. Find it first. | WI-043 |
| 7 | After the first prompt (from the draft) the session does not show as working; after a second prompt it does. | Likely: `create_session` in client core upserts the session from the HTTP answer after the call. A newer `session_updated` (status `running`) can come first, and the older answer then overwrites it. Fix with an ordering rule: `sessions.rev`, a counter that the server raises at each change of the row; the client keeps the newest `rev`. Check the subscribe order too. | WI-044 |
| 8 | A queued follow-up disappears after a reload, but pi still sends it. | The queue is client state only. Pi sends `queue_update {steering, followUp}` with the complete queue at each change; `get_state` has only a count. | WI-044 |
| 9 | Thinking rows show a clock icon. Code block headers show no language. The delegate tab says "no model" when the parent used the default model. | Small view gaps. | WI-043 |
| 10 | While a terminal has focus, the first click on the "+" menu was lost once. | Unknown; maybe the terminal takes the mouse down. | WI-043 |

## 3. Model list (WI-045)

- Runner protocol: `models {cwd}` → `models_result {models}`. The runner never uses a live session for this, because a model switch would change that session. It starts a short, isolated `pi --mode rpc --no-session` in the given `cwd` (same agent dir and env as a session), sends `get_available_models`, and for each model with `reasoning: true` sends `set_model` and then `get_available_thinking_levels` (this RPC applies to the current model only). A model without reasoning has `["off"]`. Then it stops the process.
- Cache: the runner keeps the answer for 60 s. The key is the `cwd` (a project can have its own `.pi` models) and the layer generation: a `sync_config` drops the cache. A failed pi start or RPC gives an error answer; the API answers 502 with the pi error text, and the UI shows the error and a retry.
- A model entry: `{provider, id, name, reasoning, thinking_levels}`. Keep the raw pi JSON fields that the UI does not need out of the protocol. A default that is not in the list shows as "default model (not found)".
- REST: `GET /workspaces/{ws}/models` (`View`) → `{items, default: {provider, id, thinking}?}`. The default comes from the generated `settings.json` (`defaultProvider`, `defaultModel`, `defaultThinkingLevel`).
- UI: the model picker of the draft and of the prompt box is a popover list grouped by provider, with a filter field. The thinking control shows only the levels of the chosen model. The choice of a live session goes through `POST /sessions/{s}/model {provider, model_id, thinking}` (exists). The old free-text model dialog goes.

## 4. Sessions without a project: chats (WI-046)

- A chat is a session with no project. `sessions.project_id` becomes nullable; `Session.project_id` becomes `Option<ProjectId>`.
- The runner makes a new empty directory for each chat: `/ws/chats/<slug>/`. It is not a git repository. Pi runs there.
- REST: `POST /workspaces/{ws}/sessions {title?, model?, thinking?, prompt?, client_request_id?}` makes a chat (`Edit` right). The response and the idempotency rules are the same as for a project session.
- Archive of a chat keeps its directory (it is small, and restore needs it). Delete of a chat removes the directory, after its children (delegates and side chats share the directory) are deleted.
- Migration: SQLite cannot drop `NOT NULL` with `ALTER TABLE`, and sqlx runs each migration in a transaction (see the WI-035 note on `0004`). Use the same `writable_schema` change as `0004` for the column definition, then check with `PRAGMA foreign_key_check` and `PRAGMA integrity_check` in a test that has prompts, marks, schedule runs and delegates in the old schema.
- Rights: all session endpoints take the workspace from `sessions.workspace_id`, not from the project. Audit each endpoint; test each one with a chat.
- Files tab: works on the chat directory (no Changes view: the toggle shows only "All files"). Terminal: works.
- UI: the draft project picker has "No project (chat)" at the top. The sidebar card of a chat shows a chat icon in place of the project initial and "Chat" in place of the project name. The project filter has a "Chats" row.
- Scheduler: no change (a schedule needs a project).

## 5. Side chats (WI-047)

A side chat is a second conversation that starts from the context of a session. The user asks a question there without a change to the main session. (In T3 Code a side chat opens as a thread tab in the right panel.)

- A side chat is a child session: `parent_session_id` is the parent, the trigger is `side_chat`, the project and `cwd` are those of the parent, and it has no worktree of its own.
- Start (a separate start mode, because pi does not allow `--fork` with `--session`): `StartSession` gets `fork_from: Option<String>` (the parent session file). The runner makes a pi session id, starts `pi --mode rpc --fork <parent file> --session-id <id>`, and reports the new session file in `session_started`. The server stores it in `pi_session_file`. All later starts resume that file with `--session` and never fork again.
- Retry after a partial failure: before a fork, the runner looks for a session file with that pi session id in the session directory. If it exists, it resumes it. If the parent has no session file yet, the side chat starts empty.
- Lifecycle, under the same parent lock as delegates (WI-035): a create that races with the archive of the parent fails; archive of the parent archives and stops its side chats and delegates before its worktree or chat directory goes; restore of a side chat needs a parent that is not archived; delete of a parent deletes its children first. `child_count` counts the children that are not archived; archive, restore and delete of a child change it, and the server sends `session_updated` for the parent.
- REST: `POST /sessions/{s}/side-chats {prompt?, client_request_id?}` (`Edit` right) → the new session (and `prompt_error`, as for a create). The parent must exist, must not be archived and must not be a child itself.
- A side chat is a normal session after its start: prompts, abort, model, archive. It does not change the parent. Archive of the parent archives its side chats (as for delegates).
- UI: a "Side chat" button in the session top bar and in the "+" menu opens a `chat:<session_id>` tab in the right panel with the transcript and a prompt box. "Open in main view" moves it to the main column.

## 6. Children list (WI-047)

- `GET /sessions/{s}/children?archived=` → the delegates and side chats of a session, running and finished, newest first. `GET /sessions/{s}/delegates` stays as a filter of it.
- `Session` gets `child_count` (children that are not archived), so the sidebar card shows the right number after a restart (iteration 2 follow-up of WI-036).
- UI: a "Children" tab kind in the right panel (`children`). It lists each child with its kind icon (delegate or side chat), title, status, model and age. A click opens the child in its tab (`delegate:` or `chat:`). The "+" menu has "Children" and keeps the short list of running children.
- Children never show as mailbox rows. The card shows the count with an icon.

## 7. Backlog and follow-ups

Selected for this iteration (the rest stays in the backlog of `docs/work/README.md`):

| Area | Work | Item |
|---|---|---|
| Session view | Sender names and local time in the hover row; clickable links in markdown; Escape and focus order in dialogs; a delegate or side chat in the main view hides Archive and settle and shows a link to the parent; repeated provider errors fold into one row with a count. | WI-043 |
| Sessions | `SessionMarks` version (no stale overwrite); `sessions.rev` ordering; worktree status in the top bar (ahead, behind, changed files); restore of archived worktree sessions. | WI-044 |
| Terminal | Rebuild the server terminal list after a server restart (`terminal_list`); a rate limit for input and a limit of 8 terminals for each session; mouse reporting to programs; bold and italic faces; box-drawing characters drawn as lines; the two real-PTY tests that failed under load. | WI-048 |
| Settings | Rebuild the rows of Members, Projects, Schedules, Config files and Secrets with the settings row layout; a user lookup for "Add member" (`GET /users?query=`, admins and owners); masked secret input; conditional writes (`If-Match` with a revision) for config files and schedules; the `schedule_run` WebSocket event in the client store. | WI-049 |
| Git | Git credentials for the git of pi sessions (`git.<host>` secrets through a credential helper in the runner); `GitOp::Checkout` so that `fixed_branch` schedules work; `If-Match` on schedule `PATCH` with the WI-049 revisions. | WI-050 |
| Runtime | Rebuild the activity guards after a runner reconnect; the six-hour guard cap as a `[docker]` setting; a component-wise `openat` walk for the files API; per-branch BuildKit cache ids in the Dockerfiles. | WI-053 |
| Backlog | Check each backlog entry of `docs/work/README.md` against the code; mark the done ones (for example the epochs, `last_seq`, gaps and `remove_session` of WI-024) and keep only real gaps. | WI-052 |

Not in this iteration: security hardening (PKCE, token revoke, proxy session end, rate limits at the proxy), pinned base image digests, amd64 and Linux host tests, prompt images, a server-side message search.

## 8. Work items and waves

| Item | Title | Wave | Depends on |
|---|---|---|---|
| WI-043 | UI fixes and session view polish | 11 | — |
| WI-044 | Session state fixes: ordering, queue, restore, marks, worktree status | 11 | — |
| WI-045 | Model list and model picker | 11 | — |
| WI-048 | Terminal follow-ups | 11 | — |
| WI-052 | Backlog audit (docs only) | 11 | — |
| WI-046 | Chats (sessions without a project) | 12 | 044 |
| WI-049 | Settings follow-ups | 12 | 043 |
| WI-053 | Runtime follow-ups | 12 | 044 |
| WI-047 | Side chats and the children API (backend) | 13 | 044, 046 |
| WI-050 | Git follow-ups | 13 | 049 |
| WI-051 | Side chat tab and children tab (UI) | 14 | 047 |

Owners of shared code (the other items do not change it):

- Session create endpoints and their protocol types: WI-046 (WI-044 adds only `rev` to `Session` and the ordering rule in client core).
- Model and thinking controls of the draft and the prompt box: WI-045. WI-043 changes only the draft project list.
- Terminal colors (`perry-terminal` palette API and the theme mapping): WI-043. Terminal drawing (fonts, box drawing, mouse): WI-048.
- Schedule revisions: WI-049. WI-050 uses them.
- The parent lock and the archive order of child sessions: WI-035 code; WI-047 extends it.

Rules:

- At most five building children at a time (disk space). The orchestrator deletes the `target/` folders of a child worktree after the merge.
- Each branch is merged with `main` before the orchestrator merges it, and `scripts/check-all.sh` passes on the result.
- Migration numbers: `0006` WI-044, `0007` WI-046, `0008` WI-047, `0009` WI-049, `0010` WI-053 (if needed).
- Protocol version: the orchestrator raises it once at the end.
- Each UI change is checked by the orchestrator in Chrome on the local stack after the merge (light and dark theme, and a phone width of 390 px).
