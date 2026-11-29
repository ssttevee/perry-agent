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
| 7 | After the first prompt (from the draft) the session does not show as working; after a second prompt it does. | Likely: the create call starts the run before the client subscribes, so the client misses the first `running` change, or the mailbox misses `last_prompt_at` of the first prompt. Find it first. | WI-044 |
| 8 | A queued follow-up disappears after a reload, but pi still sends it. | The queue is client state only. | WI-044 |
| 9 | Thinking rows show a clock icon. Code block headers show no language. The delegate tab says "no model" when the parent used the default model. | Small view gaps. | WI-043 |
| 10 | While a terminal has focus, the first click on the "+" menu was lost once. | Unknown; maybe the terminal takes the mouse down. | WI-043 |

## 3. Model list (WI-045)

- Runner protocol: `models {cwd}` → `models_result {models}`. The runner asks pi: it sends `get_available_models` to a live pi process of the workspace, or it starts a short `pi --mode rpc --no-session` in the given `cwd` when no process is live (with the same agent dir and env as a session), and stops it after the answer. The runner keeps the answer for 60 s.
- A model entry: `{provider, id, name, reasoning, thinking_levels}`. `thinking_levels` comes from pi (`get_thinking_levels` for the model, or the pi rule: `["off"]` without reasoning). Keep the raw pi JSON fields that the UI does not need out of the protocol.
- REST: `GET /workspaces/{ws}/models` (`View`) → `{items, default: {provider, id, thinking}?}`. The default comes from the generated `settings.json` (`defaultProvider`, `defaultModel`, `defaultThinkingLevel`).
- UI: the model picker of the draft and of the prompt box is a popover list grouped by provider, with a filter field. The thinking control shows only the levels of the chosen model. The choice of a live session goes through `POST /sessions/{s}/model {provider, model_id, thinking}` (exists). The old free-text model dialog goes.

## 4. Sessions without a project: chats (WI-046)

- A chat is a session with no project. `sessions.project_id` becomes nullable; `Session.project_id` becomes `Option<ProjectId>`.
- The runner makes a new empty directory for each chat: `/ws/chats/<slug>/`. It is not a git repository. Pi runs there.
- REST: `POST /workspaces/{ws}/sessions {title?, model?, thinking?, prompt?, client_request_id?}` makes a chat (`Edit` right). The response and the idempotency rules are the same as for a project session.
- Archive of a chat keeps its directory (it is small, and restore needs it). Delete of a chat removes the directory.
- Files tab: works on the chat directory (no Changes view: the toggle shows only "All files"). Terminal: works.
- UI: the draft project picker has "No project (chat)" at the top. The sidebar card of a chat shows a chat icon in place of the project initial and "Chat" in place of the project name. The project filter has a "Chats" row.
- Scheduler: no change (a schedule needs a project).

## 5. Side chats (WI-047)

A side chat is a second conversation that starts from the context of a session. The user asks a question there without a change to the main session. (In T3 Code a side chat opens as a thread tab in the right panel.)

- A side chat is a child session: `parent_session_id` is the parent, the trigger is `side_chat`, the project and `cwd` are those of the parent, and it has no worktree of its own.
- Start: the runner starts pi with `--fork <parent session file> --session-id <new id>`, so the side chat has the whole conversation of the parent up to now. If the parent has no session file yet, the side chat starts empty.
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
| Sessions | `SessionMarks` version (no stale overwrite); worktree status in the top bar (ahead, behind, changed files); restore of archived worktree sessions. | WI-044 |
| Terminal | Rebuild the server terminal list after a server restart (`terminal_list`); a rate limit for input and a limit of 8 terminals for each session; mouse reporting to programs; bold and italic faces; box-drawing characters drawn as lines; the two real-PTY tests that failed under load. | WI-048 |
| Settings | Rebuild the rows of Members, Projects, Schedules, Config files and Secrets with the settings row layout; a user lookup for "Add member" (`GET /users?query=`, admins and owners); masked secret input; conditional writes (`If-Match` with a revision) for config files and schedules; the `schedule_run` WebSocket event in the client store. | WI-049 |
| Runtime and git | Git credentials for the git of pi sessions (`git.<host>` secrets through a credential helper in the runner); `GitOp::Checkout` so that `fixed_branch` schedules work; optimistic locking for schedule `PATCH`; rebuild the activity guards after a runner reconnect; the six-hour guard cap as a `[docker]` setting; a component-wise `openat` walk for the files API; per-branch BuildKit cache ids in the Dockerfiles. | WI-050 |

Not in this iteration: security hardening (PKCE, token revoke, proxy session end, rate limits at the proxy), pinned base image digests, amd64 and Linux host tests, prompt images, a server-side message search.

## 8. Work items and waves

| Item | Title | Wave | Depends on |
|---|---|---|---|
| WI-043 | UI fixes and session view polish | 11 | — |
| WI-044 | Session state fixes: working state, queue, restore, marks, worktree status | 11 | — |
| WI-045 | Model list and model picker | 11 | — |
| WI-046 | Chats (sessions without a project) | 11 | — |
| WI-048 | Terminal follow-ups | 11 | — |
| WI-047 | Side chats and the children list | 12 | 044, 046 |
| WI-049 | Settings follow-ups | 12 | 043 |
| WI-050 | Runtime and git follow-ups | 12 | 044 |

Rules:

- At most five building children at a time (disk space). The orchestrator deletes the `target/` folders of a child worktree after the merge.
- Merge order in wave 11: WI-043, WI-045, WI-048, WI-044, WI-046. Each branch is rebased on `main` (or merged with `main`) before the orchestrator merges it, and `scripts/check-all.sh` passes on the result.
- Migration numbers: `0006` WI-044, `0007` WI-046, `0008` WI-047, `0009` WI-049, `0010` WI-050.
- Protocol version: the orchestrator raises it once after wave 12.
- Each UI change is checked by the orchestrator in Chrome on the local stack after the merge (light and dark theme, and a phone width of 390 px).
