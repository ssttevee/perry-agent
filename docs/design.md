# Perry: design

Status: draft v0.3 (2026-11-28)

Iteration 2 (UI v2, delegates, files, terminal) has its plan in [`design-v2.md`](design-v2.md). Iteration 3 (fixes, chats, side chats, backlog) has its plan in [`design-v3.md`](design-v3.md).

Perry is a self-hosted manager for coding agents. It wraps the [pi](https://github.com/earendil-works/pi) coding agent. It targets home labs. Many users can use one instance. They sign in with OIDC (Authelia). Perry groups repositories into projects, and projects into workspaces.

## 1. Goals

- Run pi sessions on a home-lab server and use them from a desktop app and a web UI.
- Support many users on one instance. Identify users with OIDC.
- Group many projects (git repositories) into one workspace.
- Use a workspace to keep the projects of different clients apart, and to share a group of projects with other users.
- Let one desktop client connect to many Perry servers at the same time and show all of them in one UI.
- Save and list all sessions. Let users continue an old session.
- Optionally give each session its own git worktree.
- Supply global and workspace-level extensions, skills, AGENTS.md, prompts and settings.
- Run scheduled tasks at the workspace level.

## 2. Non-goals for v1

- Security hardening. The first users are family members on a trusted network. The design keeps a path to hardening (section 8.5), but v1 does not do it.
- A permission system for agent tools.
- Agent harnesses other than pi. The runner hides pi behind an adapter trait, so we can add others later.
- Mobile native apps.

## 3. Terms

| Term | Meaning |
|---|---|
| Server | One Perry instance (`perry-server`). It owns the SQLite database and the API. |
| User | A person who signs in with OIDC. The key is the OIDC `sub` claim and the issuer. |
| Workspace | A group of projects. It is the unit of isolation and sharing. It has one runner. |
| Member | A user with a role in a workspace: `owner`, `editor` or `viewer`. |
| Project | One git repository in a workspace. |
| Session | One pi conversation. It belongs to one project. It has a fixed working directory. |
| Private session | A session that only its owner (`created_by`) can see and prompt (section 7, `docs/design-v10.md` section 2). |
| Worktree | An optional git worktree that a session creates for itself. |
| Runner | The container for one workspace. It runs `perry-runner`, pi processes and a Docker daemon. |
| Schedule | A cron rule that starts a session in a workspace. |
| Layer | A set of config files: global, workspace or project. |
| Client | The desktop app or the web UI. |

## 4. Architecture

```
Desktop client (GPUI) ──┐  connects to many servers
Web client (GPUI/wasm) ─┤  connects to one server (same origin)
                        │  HTTPS + WebSocket
                        ▼
  perry-server (axum, SQLite, OIDC, scheduler, Docker API)
        │  WebSocket (runner protocol)
        ▼
  Workspace runner container (one per workspace, Docker-in-Docker)
    ├─ perry-runner daemon: pi processes, git worktrees, event buffers
    ├─ pi --mode rpc  × N   (one per live session)
    └─ dockerd              (the workspace's own containers, networks, volumes)
```

### 4.1 Components

| Component | Crate or path | Job |
|---|---|---|
| Protocol | `crates/perry-protocol` | Shared serde types for the REST API, the client WebSocket and the runner protocol. |
| Server | `crates/perry-server` | HTTP API, WebSocket hub, auth, SQLite, workspace lifecycle, scheduler. |
| Runner | `crates/perry-runner` | Daemon in the workspace container. Starts and stops pi, relays events, runs git operations. |
| Git | `crates/perry-git` | Git worktree and branch operations. The runner uses it. |
| Layers | `crates/perry-layers` | Merges the global, workspace and project config into a generated pi agent dir. |
| Scheduler | `crates/perry-scheduler` | Cron parse, next-run calculation, overlap and catch-up rules. No I/O. |
| Client core | `crates/perry-client-core` | Connections to many servers, a local SQLite cache, the client state. |
| UI | `ui/perry-ui` | GPUI views and widgets. The desktop app and the web app use the same views. |
| Desktop app | `ui/desktop` | The native entry point. |
| Web app | `ui/web` | The wasm entry point. The server serves the files. |
| Runner image | `docker/runner` | The image for the workspace container. |

## 5. Data model (server SQLite)

The server uses one embedded SQLite file (`/data/perry.db`) in WAL mode with `sqlx` migrations. IDs are UUID v7 strings. Times are UTC RFC 3339 text.

```
users(id, oidc_issuer, oidc_sub, email, display_name, is_admin, created_at, last_seen_at)
  UNIQUE(oidc_issuer, oidc_sub)
api_tokens(id, user_id, kind[web_session|desktop|cli], token_hash, name, created_at, last_used_at, expires_at)
workspaces(id, slug, name, owner_id, runner_state, runner_container_id, runner_image, created_at, archived_at)
workspace_members(workspace_id, user_id, role[owner|editor|viewer], added_by, added_at)
projects(id, workspace_id, slug, name, git_url, default_branch, path, created_at, archived_at)
sessions(id, workspace_id, project_id NULL, pi_session_id, pi_session_file, title, cwd,
         worktree_id NULL, model, status[idle|running|waiting_ui|error|stopped],
         trigger[manual|schedule|delegate|side_chat], schedule_run_id NULL, created_by, created_at,
         last_activity_at, archived_at, cost_usd, tokens_in, tokens_out,
         activity_rev, last_prompt_at NULL, last_run_ended_at NULL,
         parent_session_id NULL, delegate_key NULL UNIQUE, rev, child_count,
         forked_from NULL, private)
         -- private: 0 or 1, migration 0156 (section 7).
         -- project_id is NULL for a chat (a session without a project, section 11).
session_marks(user_id, session_id, settled_rev NULL, settled_at NULL, unsettled_at NULL,
              seen_rev NULL, version)              -- per user; cascade on delete
worktrees(id, project_id, path, branch, base_branch, created_at, removed_at, base_commit NULL)
session_prompts(id, session_id, user_id, kind[prompt|steer|follow_up], text, sent_at)
session_merges(id, parent_session_id, side_chat_id, text, created_by, created_at,
               delivered_at NULL)                   -- old merge back (WI-066), no code uses it now; cascade on delete
session_links(session_id, target_session_id, created_by, created_at, prompt_id NULL,
              delivery_id, delivered_at NULL)       -- thread links, section 9.2.3; PK (session_id, target_session_id); cascade on delete
schedules(id, workspace_id, project_id NULL, name, cron, timezone, prompt, model,
          worktree_mode[fresh_worktree|fixed_branch|checkout], branch NULL,
          overlap[skip|queue|parallel], catch_up[skip|run_once], enabled,
          next_run_at, created_by, created_at, private)   -- private: migration 0156
schedule_runs(id, schedule_id, session_id NULL, planned_at, started_at, finished_at, outcome)
config_files(id, scope[global|workspace], workspace_id NULL, path, content, updated_by, updated_at)
secrets(id, scope[global|workspace|user], owner_id, name, value_encrypted, updated_at)
```

`activity_rev` counts the meaningful activity of a session: a recorded prompt, the end of an agent run (`agent_end`), the start of a UI request and the change to `error`. An idle stop, usage updates and tool events do not change it (`last_activity_at` changes for them). `cost_usd`, `tokens_in` and `tokens_out` hold the totals of the last `stats` event of the runner (after each settled turn). `tokens_in` is `input + cache_read + cache_write`. The server sets absolute values, so a replay changes nothing, and it ignores a snapshot of only zeros. A change raises `rev` and sends `session_updated`. `session_marks` keeps the settle and seen state of each user. The rules that use these fields are in `docs/design-v2.md` section 4.4. The client-core helper `mailbox_state` is the one place for them.

`sessions.rev` is a counter that the server raises in every `UPDATE` of a session row (the SQL of each statement does it, not a trigger, so `RETURNING` shows the new value). `Session.rev` carries it. A client keeps the `Session` with the highest `rev`: an HTTP answer, a `session_updated` event, a list and the cache all pass the same check, and a value with a lower `rev` is dropped. An equal `rev` is the same row state (or an older server that sends no `rev`), so the last one wins. A list never removes a row that a newer event added. This fixes the case where the answer of a create call (older) came after the `running` event (newer). `session_marks.version` works in the same way for the marks of one user: the server raises it in the same transaction as the write, and the client ignores an event or a load answer with a lower `version`. `worktrees.base_commit` is the commit that the session branch started from (section 11). Rows from before migration `0006` have no value.

A delegate session has a `parent_session_id` and the trigger `delegate`. It has the project, the `cwd` and the creator of its parent, and no worktree. `delegate_key` (`<parent_session_id>/<toolCallId>`) makes the creation of a delegate safe to repeat. See `docs/design-v2.md` section 7.

A side chat is a second conversation next to a session. It has a `parent_session_id` and the trigger `side_chat`. It has the project, the `cwd`, the model and the workspace of its parent, and no worktree. Its creator is the user who made it (not the creator of the parent). `child_count` is the number of children (delegates and side chats) of a session that are not archived. Database triggers keep it up to date (migration `0008`) for each path: create, archive, restore, delete of a child, and the delete of a parent. Each change of the count also raises `rev` of the parent, so a client that gets the parent in a later answer keeps the newer count. The server sends `session_updated` for the parent after each change. A delegate or a side chat cannot be a parent.

Pi stores the session content in its own JSONL files. Perry does not copy the content into SQLite. The `sessions` table is an index. Pi does not know about users, so `session_prompts` records who sent each prompt.

## 6. Authentication

### 6.1 Server as the only OIDC client

- The server is a confidential OIDC client of Authelia. It uses the authorization code flow with PKCE. It uses the `openidconnect` crate.
- After the callback, the server creates or updates the `users` row and issues its own token.
- The web client gets an HTTP-only session cookie.
- The desktop client gets a bearer token (section 6.2).
- The server maps an OIDC group (config `admin_group`, for example `perry-admins`) to `is_admin`.

### 6.2 Desktop sign-in

1. The desktop app starts a loopback HTTP listener on `127.0.0.1:<random port>`.
2. It opens `https://<server>/api/v1/auth/login?client=desktop&redirect=http://127.0.0.1:<port>/cb&state=<nonce>` in the system browser.
3. The server does the OIDC flow with Authelia.
4. The server redirects to the loopback URL with a one-time code.
5. The desktop app exchanges the code for a long-lived `desktop` token at `POST /api/v1/auth/token`.
6. The desktop app stores the token in the OS keychain (`keyring` crate).

With this flow, the desktop app is never registered in Authelia. Each server can use a different Authelia instance.

### 6.3 Dev mode

Config `auth.mode = "dev"` turns off OIDC. In dev mode, a request header `X-Perry-Dev-User: <name>` selects the user. Use it only for local development and tests.

### 6.4 Private CA and browser redirect

- `auth.ca_file` is a PEM bundle with extra CA certificates for the OIDC provider. The server trusts the system roots and this file.
- A browser page load without a session (`GET` or `HEAD` with `Accept: text/html`) goes to `/api/v1/auth/login?client=web&redirect=<path>`. The redirect target is always a local path. Other clients get the JSON 401.

## 7. Authorization

| Action | owner | editor | viewer | instance admin |
|---|---|---|---|---|
| See the workspace, its projects and sessions | yes | yes | yes | yes |
| Create sessions and chats, send prompts, answer UI requests | yes | yes | no | yes |
| Manage projects, schedules, workspace config | yes | yes | no | yes |
| Manage members, secrets, delete the workspace | yes | no | no | yes |
| Edit the global config, create workspaces for others | no | no | no | yes |

Any user can create a workspace. The creator becomes its owner.

Private sessions (WI-156, `docs/design-v10.md` section 2) are an exception to the first row. A person sets `private` when they create a session or a chat. Only the owner (`sessions.created_by`) can see and use a private session. Every other user gets 404 on each route of it, as for a session that does not exist. This includes instance admins and the owners of the workspace. The workspace role still applies to the owner: a viewer cannot create a session. An instance admin can delete a private session of another user with `DELETE /sessions/{s}?force=true`, and the session list of an admin has only the count `hidden_private`. One rule decides all of this: `Session::visible_to` (database model), used by `AppState::session_access` for each route, by the session lists and by the WebSocket hub. The children and the forks of a private session, and the sessions of a private schedule, are private with the same owner. A private session is shared later with `PATCH {private: false}`; the other way is not possible. Limit: this is privacy in the API and in the app, not isolation. The sessions of a workspace share one container, so a shell in a shared session can read the files of a private session.

## 8. Workspace runner

### 8.1 Container

- The server creates one container for each workspace with the Docker API (`bollard`).
- The image is `docker/runner`. It contains Node 22, pi, git, common toolchains, `dockerd` and `perry-runner`.
- The container runs privileged. It starts `dockerd`, and then `perry-runner`.
- Each workspace has these Docker volumes:
  - `perry-ws-<id>-data` mounted at `/ws`. It holds repositories, worktrees, sessions and the generated agent dir. With `[docker] workspace_data_dir` set, `/ws` is the host folder `<dir>/<workspace id>` instead (a bind mount, design v11 section 2). A helper container makes the folder and moves an old volume into it when the container is created again. The old volume stays.
  - `perry-ws-<id>-docker` mounted at `/var/lib/docker`. It holds the inner Docker state.
- The server and the runner talk over a Docker network (`perry-net`). The server connects to `ws://perry-ws-<id>:7070`. A per-container token, set at create time, protects the connection.
- When the server restarts, the runner containers continue to run. Live pi sessions continue too.
- The runner token is an encrypted workspace secret with the reserved name `perry.runner_token`. The server saves it before it creates the container.
- `runner_state` holds the intent and the state. `starting`, `running` and `error` mean "should run": at startup, the server reconcile starts these runners again. `stopping`, `stopped` and `removing` mean "should not run". `none` means "never started".
- Containers and volumes have the label `perry.workspace=<id>`. The server does not mount or delete a volume without this label.
- At the next start of a stopped runner, the server compares the image ID of the container with the local image ID of `docker.runner_image`. If they differ, it creates the container again with the same volumes and token. A running runner is not replaced at a start. An admin can use `POST /workspaces/{ws}/recreate`.
- Every `docker.image_check_interval_secs` (default 300; 0 turns it off) the server compares the image ID of each connected runner with `docker.runner_image`. If they differ and no session of the workspace works and no terminal is watched, the server creates the container again, like `recreate`. The check is made again under the lifecycle lock. Else the runner keeps running, the server logs it once, and the workspace has `runner_image_outdated: true` (the settings show "Runner image is out of date"). A check that cannot tell (no image, Docker error) sets nothing: a missing field never means "current".
- A change of the image must not take the workspace down (WI-169):
  - `PATCH /workspaces/{ws}` with a new `image_override` or `runner_image` first makes sure that the image is on the host. For an instance admin, the server pulls a missing image. For other users, the image must be on the host already. If the image cannot be had, the answer is 400 `image_unavailable` with the image name and the Docker error, and the server changes no field of the request. The request waits for the pull. A clear (`""`) and the same value need no check.
  - `recreate` (the route, the image check and the self-update) gets the new image (local or pull) before it stops and removes the old container. If the image cannot be had, the call fails, and the old container and the state stay. The first failed pull of an image is logged as an error. The next failures of the same image are logged at the level `debug`, until a pull works.
  - `recreate` of a workspace without a container starts the runner when the state says that it should run (`starting`, `running` or `error`). A success sets `running`. A dead container of such a workspace is created again and started. A stopped workspace stays stopped, and needs no image. A running container in the state `stopping` or `stopped` is not started again. A recreate in the state `removing` is refused.
  - When the self-update puts the old image back after a failed change, it does not recreate a container that uses the old image already.
- `perry-server --config <file> cleanup-orphans [--apply]` removes containers and volumes with the `perry.workspace` label and no workspace row. It is a dry run without `--apply`. Stop the server before you use it.
- While a session is `running` or `waiting_ui`, the server holds an activity guard for its runner, so that the idle stop does not stop the runner during a long tool call. A guard ends after `docker.session_guard_max_quiet_secs` (default 21600, six hours) without an event. After a reconnect the client resyncs each tracked session. The runner then sends the current `session_state` of each one, and the pool takes the guards again.
- A runner that gets a request type or a frame that it cannot parse, and that has an `id`, answers `error {code: "unsupported"}` at once. An older runner ignores such a request, so the server waits for its timeout. The image check above replaces such a runner when it is idle.
- The server process must be on `perry-net` to reach `perry-ws-<id>`. A server that runs on the host (for example in development on Docker Desktop) cannot resolve the alias. See WI-020.

### 8.2 Filesystem layout in the runner

```
/ws/AGENTS.md                          workspace context (generated from the workspace layer)
/ws/.agent/                            generated pi agent dir (PI_CODING_AGENT_DIR)
/ws/.config/global/                    copy of the global layer files
/ws/.config/workspace/                 copy of the workspace layer files
/ws/projects/<project>/                main checkout of each project
/ws/worktrees/<project>/<slug>/        session worktrees
/ws/chats/<slug>/                      one empty directory for each chat (not a git repository)
/ws/sessions/                          pi session JSONL files (--session-dir)
```

### 8.3 Docker in Docker

Each workspace has its own Docker daemon. Agents can use `docker` and `docker compose`, and the containers of one workspace do not show in another workspace. To remove a workspace, remove its container and its two volumes.

The server can expose a port of a workspace service through its port proxy (WI-019):

- The host name is `<port>--<workspace-slug>.<proxy-base-domain>`. The upstream is always `perry-ws-<id>:<port>`. The proxy blocks ports 7070, 2375 and 2376 by default.
- The Perry session cookie never goes to a proxy host. The main origin issues a single-use grant (`GET /api/v1/proxy/authorize`). The proxy host exchanges the grant for a host-only proxy cookie. A per-browser nonce cookie stops login CSRF.
- Each request checks the proxy session, the host, the workspace and the `View` right of the user.
- The proxy does not start a stopped workspace. It answers 503.
- Deployment needs a wildcard DNS name and a wildcard TLS certificate for the proxy base domain. The proxy base domain must not be a parent of the main host. The `[proxy]` config section sets `base_domain` (see `docs/perry-server.example.toml`); without it, the proxy is off.
- Dev servers that check the `Host` header (for example Vite `allowedHosts`) need the public proxy host name in their config.

### 8.4 Terminals

Design iteration 2 adds terminals: shells in the runner container. `docs/design-v2.md` section 8.3 has the full rules. This section lists the parts that the runner and the server implement (WI-039).

- A terminal belongs to a session. It runs `$SHELL -l` (or `/bin/bash -l`) on a PTY in the `cwd` of the session. The runner uses the `portable-pty` crate, because the workspace forbids `unsafe` code.
- The runner keeps the last 512 KiB of output for each terminal. Each byte has an offset (0 at the start of the terminal). A replay starts after the next `\n` when the runner dropped old bytes.
- The runner takes the replay and the live receiver in one step under one lock. After each replay it sends `SIGWINCH` to the foreground process group.
- A terminal ends on `terminal_close`, when the shell exits, when the session is archived (`remove_session`), and after 24 hours without a watcher.
- Terminals do not live through a runner restart. `hello_ack` has a `boot_id` that names the runner process. The server ends its terminals with the reason `runner_restarted` when the `boot_id` changes. The server keeps the registry of the terminals in memory only.
- A terminal with a watcher holds an activity guard for its runner, with the same cap as a running session.

### 8.5 Hardening path (later)

- Replace `--privileged` with the Sysbox runtime (`--runtime=sysbox-runc`). The image stays the same.
- Add egress rules for each workspace network.
- Add a pi extension with a `tool_call` gate that sends approvals to the client.

## 9. Pi integration

### 9.1 Process model

- The runner starts one `pi --mode rpc` process for each live session.
- Command line: `pi --mode rpc --session-dir /ws/sessions --approve [--session <file> | --session-id <id> [--fork <file>]] [--model <id>]`. Use the flags that pi supports. Check them against `pi --help` for the pinned pi version. `--session` resumes a file. A side chat starts with `--fork <parent file> --session-id <id>`: pi does not allow `--fork` with `--session`, and `--session-id` chooses the id of the new session.
- Environment: `PI_CODING_AGENT_DIR=/ws/.agent`, plus provider keys from the workspace secrets.
- Working directory: the project checkout or the session worktree.
- The runner stops a pi process after an idle timeout (default 30 minutes). A new prompt starts the process again and resumes the session file.
- The runner uses the `pi-codes` crate for the RPC framing and types. An adapter trait `AgentBackend` hides pi from the rest of the runner.

### 9.2 Events and sync

- The runner gives each pi event a session sequence number (`seq`). It keeps the recent events in a ring buffer for each session.
- The event payload in the Perry protocol is the raw pi event JSON (`serde_json::Value`). The server does not parse it. The client decodes it with the `pi-codes` models. Thus a new pi event type does not need a Perry protocol change.
- The first `seq` of a session is 1. A request for events `since` a `seq` is exclusive: it returns the events after that `seq`.
- The runner adds one event of its own, `perry_session_stopped`, with the reason `idle`, `requested` or `exited`. The server maps it to the session status.
- Each session event stream has an `epoch`, an opaque string. The runner makes it when it creates the session entry. It stays the same for idle stops and process restarts. A new runner process, or a session that was removed and created again, has a new epoch, and `seq` starts at 1. A `seq` is only valid inside one epoch.
- The runner keeps the last `queue_update` event of each session (the complete pi queue: steering and follow-up messages). It updates it under the same lock as the event buffer, so the queue and the `seq` always match. The event also stays in the ring buffer, so a resync replays it. The runner clears the queue when the pi process stops and when a new process starts, because the queue is part of the process. `get_entries` returns the queue at the `last_seq` mark (`EntriesResponse.queue`, always set by a runner that knows the field; missing means "unknown"). The client shows it after a reload, and later `queue_update` events replace it. A `perry_session_stopped` event clears it in the client.
- `GET /sessions/{s}/entries` returns the `epoch` and a `last_seq` that the runner reads just before it asks pi for the entries. Live events continue after `last_seq`. The entries can already contain some later events, so a client applies replayed events by message identity.
- A client does not load the whole history (WI-137). It loads the newest page (`paged=true`) and shows it at once, scrolled to the end. It loads the next older page (`before=<next_before>`) when the user scrolls near the top, and puts it before the messages. A prepend keeps the live events, `last_seq` and the identity of the messages, because a replayed event applies by identity against all loaded messages. A reload after a `gap` or a new epoch loads the newest page only. The older pages that were loaded go, and the user loads them again by scrolling. The local cache keeps the newest 200 messages and no cursor. A `perry_event_too_large` event makes one reload. The client remembers its `seq`, so the replay of the same event does not make a second reload.
- The runner keeps the parsed answer of pi to `get_entries` for 30 seconds, for at most 128 MiB of JSON over all sessions. The first page request (no `before`) asks pi and fills the cache. The older page requests read from it while no event came and no command that can change the history ran. So pi builds the answer one time for one read.
- The server forwards events to subscribed clients. The server does not store events.
- A client that reconnects sends its last `epoch` and `seq`. If the epoch is the current one and the ring buffer still has that `seq`, the runner replays the gap. Otherwise the answer is `gap`: the client reloads the entries, takes the `epoch` and `last_seq` from the response, and then follows live events. A client that sees a new epoch in a live event reloads in the same way. After a new epoch the client resyncs from `seq` 0 of the new epoch and not from the `last_seq` of the entries. A new runner process keeps all its events. The entries of the pi file do not hold a tool call that still runs, so the replay brings it. The client applies replayed events by message identity.
- The server sends `gap {session_id}` when it dropped events for a connection. The client then sends `resync`.
- When a session is archived or deleted, the server sends `remove_session` to the runner. The runner stops the pi process and drops the event buffer.
- The durable source of a session is the pi JSONL file.

### 9.2.1 Delegates

- The runner starts each pi process with `--extension /opt/perry/pi/perry/index.ts` (the Perry extension, `docker/runner/pi/perry/`). Its part `delegate.ts` adds the tool `delegate` (only for a session that is not a delegate). Its part `side-chat.ts` is for side chats (section 9.2.2).
- The extension talks to a loopback HTTP API of the runner. Each pi process has its own token. The token and the parent session id are in the environment of the process (`PERRY_SESSION_ID`, `PERRY_DELEGATE_URL`, `PERRY_DELEGATE_TOKEN`, `PERRY_DELEGATE_DEPTH`). The server cannot set these values.
- The runner sends the runner request `create_delegate` to the server. The server makes the session and starts it with the task as the prompt. A request with the same `delegate_key` returns the same session.
- The runner follows the first run of each delegate (`agent_start`, `agent_end`, process exit). It keeps the result of the first run. The extension reads it with a long poll.
- A parent can have 4 open delegates. The runner makes more calls wait.
- The archive of a parent archives its delegates first (the server marks the parent, then stops the delegates, then removes the worktree).

### 9.2.2 Side chats

- A side chat is a child session that starts as a fork of the pi session of its parent. The server sends `start_session` with `fork_from` (the session file of its parent) and without `pi_session_file`. The pi session id of the side chat is its Perry session id.
- Before a fork, the runner looks for one file `<timestamp>_<id>.jsonl` in the session directory. If the file exists (an earlier start made it and the server did not get the answer), the runner resumes it with `--session` and does not fork again. More than one file is an error. If the parent file does not exist (the parent has no content yet), the runner starts a new session with `--session-id <id>` and no `--fork`. A `fork_from` outside the session directory is `invalid_input`.
- The runner reports the new file in `session_started`. The server stores it in `pi_session_file`. Each later start resumes that file with `--session` and never forks. A side chat that has no stored file (a failed first step) forks again through the same lookup.
- The fork copies the file of the parent at that time. An agent run that is open in the parent can be missing its last entries.
- A side chat is a normal session after its start (prompts, abort, model, archive). Its pi process has no `delegate` tool (`delegate` is set, depth 1). It does not change the parent.
- One lock for each session (`parent_lock`) serializes the create of a side chat or a delegate with the archive of the parent. The create reads the parent again under the lock and fails if it is archived. The archive of a parent marks it, then archives and stops all its children (both kinds), then removes its worktree. An archive, a restore or a delete of a child takes the lock of the parent first and then the lock of the child. The restore of a child needs a parent that is not archived (`409`). The delete of a parent removes all its children in the runner before its rows (and, for a chat, before its directory). A failure of the start or of the first steps before the process runs removes the row. A failure of the first prompt keeps the session and returns `prompt_error`.

- Titles: a new side chat is "Side chat N" (N is the number of side chats of the parent, with the new one). The first accepted prompt sets the title to the first 48 characters of the prompt (white space collapsed). A title that the user changed stays. The server does this under the lock of the side chat.
- Fork point (WI-063, migration `0010`): `sessions.fork_entry_id` is the id of the last entry of the forked file that came from the parent. Pi keeps the entry ids at a fork (checked with pi 1.7.0). The runner reads the fork point from the new file right after the start (the last entry whose id is in the parent file; without the parent file, the last entry that is not later than the header). It reports it in `session_started` (`fork_entry_id`) and the server stores it once. The server sends it with each later start. A side chat of an empty parent has none, and its cursor starts at the first parent entry.
- Start data: each start of a side chat (the first fork and each resume) has `side_chat_of {parent_session_id, parent_pi_session_file, fork_entry_id}`. The runner gives the pi process `PERRY_SESSION_KIND=side_chat` and `PERRY_PARENT_SESSION_ID`, and binds its token to that parent. The side chat has no delegate state entry.
- Context: the extension hook `before_agent_start` (not for a run that an extension message starts) calls `GET /side-chat/context` on the runner loopback and returns the text as the custom message `perry-side-chat-context` (`display: true`, `details.through_entry_id`, `details.parent_session_id`). Pi stores it as a `custom_message` entry after the user message of the turn, and sends it to the LLM as a `user` message after the user text. The first block has the framing, the parent items after the fork point (user, assistant, command and file change lines of 240 characters at most) and a footer, at most 8000 characters. It keeps the newest lines and adds "- Earlier items cut." when lines go. A later turn gets a delta block (at most 4000 characters) only when the parent has new lines since the cursor. The cursor is `details.through_entry_id` of the newest context message that the side chat made itself (entries after the fork point), so a runner restart keeps it. A parent without a session file gives a first block that says so.
- Read tool (an alias since WI-072, see section 9.2.3): the extension registers `read_main_session {before?, limit?, max_chars_per_item?}` (limits 100 and 20000). It calls `GET /side-chat/parent/entries`. The answer has the parent status (`running` or `idle`, and `live`), the items newest first with a position (the index among all items from the start), and `next_before`. The runner reads the parent from its live process (`get_entries`), else from the parent file. The parent is the one that the server named at the start: the tool has no parent id.
- Lock order: the parent lock first, then the side chat lock (`api/side_chats.rs`). The start (the new row), a prompt, a model change and a read of a side chat take both locks and read the row again. An archive, a restore and a delete of a child do the same. The archive of the parent takes its own lock and then the lock of each child. No code takes the lock of a side chat and then the lock of its parent. The prompt of a main session takes its own lock (WI-066, section 9.2.3). The fork point comes from the forked file, so a parent that changes during the fork does not make it wrong.

### 9.2.3 Thread links and the read tool

A prompt can link other threads of the same workspace (WI-072, migration `0014`, design-v5 section 7). This replaces merge back (WI-066): the merge back routes, `Session.pending_merge` and the hook path are gone. The table `session_merges` stays, and old `perry-merge-back` messages still show in transcripts.

- Request: `links: [session_id]` in the prompt request and in the create session and create chat requests (for the first prompt). The server checks each target before it does anything: the user can view it (`404` otherwise), it is in the same workspace, or in a workspace that a link joins to it and that is not archived (`400` with the code `not_linked` otherwise, WI-147, `docs/design-v9.md` section 10), it is not the session itself (`400`), at most 20 links (`400`), and only a normal prompt has links (`400` for steer and follow-up). Archived targets are fine. Duplicates are dropped.
- Storage: `session_links (session_id, target_session_id, created_by, created_at, prompt_id, delivery_id, delivered_at)` with the primary key `(session_id, target_session_id)`. A link stays after the prompt. A repeated link takes the new `delivery_id` and is not delivered until the new message shows. A delete of either thread removes the row (a cascade). `Session.links` is `[{id, title?, kind, archived, workspace_id?, workspace_name?}]` (the two optional fields are set only for a target in another workspace) and each change raises `rev` and sends `session_updated`.
- Delivery: the server stores the rows with a new delivery id under the lock of the session before it sends the prompt. The prompt command carries the key `perry_thread_links` (`{delivery_id, links: [{id, title, kind, status, archived}]}`). The runner removes the key and keeps the context (`links.rs`, the slot of WI-066) until the prompt ends. The extension part `links.ts` (all sessions) returns the custom message `perry-thread-links` (`details.delivery_id`, `details.links`) from `before_agent_start`, once for each delivery id. The text says: "The user linked these threads. Use the read_thread tool to read them." and lists titles and ids.
- Marks and recovery: the `message_end` event with the custom type marks the rows of that delivery and that session delivered (one conditional update). A client that reads the entries of a session also marks the rows whose message the entries have (a lost event). A copy of the message in a fork has a delivery id that the fork has no row for, so it marks nothing. When pi refuses the prompt, the rows of the delivery go. When the answer is lost, they stay.
- The related threads: the server computes the list at each call from the database: the parent chain (`parent`, `ancestor`), all children (`child`, archived too), the linked threads (`linked`) and the parents of linked side chats (`linked_parent`), all in the workspace of the session. List mode of `read_thread` shows it. Since WI-151 it does not limit a read or a search: `read_thread` reads and searches every session of the own workspace that the user can view (the user of the last prompt, `docs/design-v9.md` section 9.6). Archived sessions can be read; a search skips them unless `thread` names one. A thread in the list is read from its live process or its file by the runner. Any other id goes to the server (`RunnerRequest::ReadLinkedThread`), which checks the `View` right at each read, and the runner of the workspace reads the file. Sessions of a linked workspace are read in the same way (WI-146, section 9.3.1): the server also checks the workspace link, both archive states and the archive state of the target. A thread link to a target in a linked workspace (WI-147) uses this path. A workspace link that a person removes makes the target unreadable, and the row of `session_links` stays. `ReadableThreads` does not list targets in other workspaces.
- The tool: `docker/runner/pi/perry/threads.ts` registers `read_thread {thread?, query?, workspace?, path?, project?, offset?, before?, limit?, max_chars_per_item?}` for all sessions. It has four modes: list (no `thread`, no `query`), read (`thread`), search (`query`, section 9.3.1) and files (`path`, WI-154: it reads a file, lists a directory, or with `query` searches the files, in the worktree of a thread or in the main checkout of a project, also in a linked workspace; `docs/design-v9.md` section 12.1). The route of the files mode is `GET /threads/files`, and the runner request is `read_workspace_files`. The runner routes are `GET /threads` (list mode), `GET /threads/{id|parent}/entries` (read mode, the paging of the old read tool) and `GET /threads/search` (search mode). The runner asks the server with `RunnerRequest::ReadableThreads` at each call, uses the answer to find a related thread and to resolve `parent`, and it fails closed (`502` when the server fails). It reads the target from its live process (`get_entries`) or from the session file that the server names, so archived threads can be read. `read_main_session` stays for side chats as an alias (`/side-chat/parent/entries`).
- Rights: the link is checked against the view right of the user who sends the prompt. Later reads of the model use the stored links. The side chat context text says: `Use the read_thread tool with thread="parent"`.
- The client core keeps the links that the user adds for the next prompt as client state (`add_pending_link`, `send_prompt_with_pending_links`). "Merge back" in a side chat tab adds a link to the side chat for the prompt box of the parent. Nothing goes to the server until the prompt.

### 9.3 Prompts from many users

- Only the runner writes to the stdin of a pi process.
- An `editor` can send a prompt to any session in the workspace. When the agent is busy, the runner sends the prompt with `streamingBehavior: "followUp"`, or `"steer"` if the user chose steer.
- `session_prompts` records the user for each prompt. The client shows the name of the sender next to each user message.

### 9.3.1 Workspace links

Two workspaces can be linked by a person (an owner of both, or an admin). The link works both ways until a person removes it (WI-143, migration `0143`, `docs/design-v9.md`). A session in one workspace can then do two things with the other workspace, and nothing more: it lists the sessions there (`list_linked_sessions`), it sends a message to one of them (`message_session`), and it reads and searches their transcripts (`read_thread`, WI-146). A prompt can also link a thread of a linked workspace (WI-147, section 9.2.3). There are no delegates across workspaces.

- The extension part `workspaces.ts` registers both tools. The runner loopback routes are `GET /workspaces/linked-sessions` and `POST /workspaces/message`. The runner adds the sender session from the token. The runner requests are `linked_sessions` and `message_session`.
- New session (WI-155, `docs/design-v9.md` section 12.2): `message_session {project, text, workspace?, title?}` without `session` starts a new top-level session in a project of a linked workspace, or of the own workspace. The server makes the session with `create_session_core` (the code of the app: a new worktree, the branch rules of the project, the model of pi), sends `text` as the first prompt with the sender note, and answers with the new session id. One asking session can start 5 sessions in one hour. The record of the start is in `workspace_messages` (migration `0155`).
- The server checks the sessions and the workspaces, the link, the right of the user (`UseSessions` in the target workspace, for the user of the last prompt of the sender session) and the rate limit (20 messages for each sender session and 60 for each link in 10 minutes). It then sends the message as a prompt, with the same locks and the same start of a stopped target as the prompt route.
- Read and search (WI-146, `docs/design-v9.md` section 9): `read_thread` takes the id of a session of a linked workspace, and `read_thread {query}` searches the transcripts of the own and the linked workspaces (`workspace` names one workspace, `thread` one thread). The runner asks the server (`ReadLinkedThread`, `SearchThreads`). The server checks the link, the archive state and the `View` right of the user (the user of the last prompt of the asking session). It then sends `ReadThreadFile` or `SearchThreadFiles` to the runner of the workspace that has the files, with the paths from its database. That runner reads the files without a pi process, and only inside its session directory. A search waits 5 seconds for each workspace, and the answer has a note for each workspace that it did not cover. One session can make 30 reads and searches across workspaces in one minute.
- Private sessions (WI-156): a private session is reachable from an agent only for a private session of the same owner (`Session::open_to_session`). This holds for `read_thread` (read, search, and the file reads of a thread), `list_linked_sessions`, `message_session`, the readable set and thread links. Any other asking session gets the answer for a session that does not exist, and a search or a list leaves the session out. A session that a private session starts with `message_session {project, text}` is private, with the same owner.
- The prompt command is `/perry-workspace-message <delivery id>` and has the key `perry_workspace_message`. The runner removes the key and keeps the message. The extension command reads it and makes the custom message `perry-workspace-message` with `pi.sendMessage` (`deliverAs` steer or followUp for a target that runs). So the delivery does not depend on a hook of `before_agent_start`, and it works for all three modes.

### 9.4 Extension UI requests

- Pi sends `extension_ui_request` for `confirm`, `select`, `input` and `editor`.
- The runner forwards the request to the server. The server sends it to all clients that show the session. It sets the session status to `waiting_ui`.
- The first `extension_ui_response` from an `editor` wins. The runner sends it to pi.
- A request with a `timeout` resolves in pi itself.
- Fire-and-forget methods (`notify`, `setStatus`, `setWidget`, `setTitle`, `set_editor_text`) go to clients as session events (`extension_ui_request` with the same fields). Only the four dialog methods also make a `ui_request` message.
- When a client subscribes to a session, the server sends the UI requests that still wait for an answer.

### 9.5 Pi parity (design-v4 section 7.1)

- Short pi process: `perry-runner::short_pi::with_session` starts `pi --mode rpc --no-session` in a cwd, runs one operation and stops the process. `models` and `commands` use it. `TtlCache` keeps the answers for 60 s for each cwd; `write_layers` and `sync_config` clear the caches.
- Runner requests (additive): `commands {cwd}` → `commands_result`; `read_export {session_id}` → `export_result {html}`; `reload_session {session_id}` → `ack` (error code `busy`). An old runner answers `unsupported`; the server maps it to 501 `runner_outdated`.
- Events that the runner adds to the stream: `stats` (after each `agent_settled`, from `get_session_stats`; fields of `SessionStats`, `context_percent` is missing when pi gives null) and `perry_session_reloaded` (after a reload). All pi events (`compaction_*`, `auto_retry_*`, `bash_execution_update`, `extension_error`, `session_info_changed`, the fire-and-forget `extension_ui_request`) already pass through as raw events.
- Slow pi commands (`compact`, `bash`) run beside the session worker, so `abort` and `abort_bash` of the same session are not blocked. They count as in flight until they end. The pi command timeout is 30 minutes.
- The export file is read only without symbolic links in its path (`not_found` otherwise).
- The server never sends `set_steering_mode`, `set_follow_up_mode`, `set_auto_compaction` or `set_auto_retry` (pi writes `settings.json` for them).
- Client core: `Message::{Custom, CompactionSummary, BranchSummary}` (plus the existing `Bash`) and `SessionView::parity` (`ParityView`: stats, compacting, retry, live bash, extension statuses and widgets, notices, editor request, errors, session name). `ClientStore` has `commands`, `compact`, `refresh_stats`, `run_bash`, `abort_bash`, `clear_queue`, `abort_retry`, `export_session`, `download_export` and `reload_session`.

### 9.6 Extensions and dynamic options (design-v4 section 6)

- pi has no schema for the options of an extension. Perry uses two sources: the flags that the extensions register, and the `perry.settings` convention in the `package.json` of an extension. Authors: see `docs/extensions.md`.
- Discovery: the runner request `extensions {cwd}` → `extensions_result {info}`. The runner runs `docker/runner/pi/introspect/introspect.mjs` with Node (`/opt/perry/pi/introspect/introspect.mjs` in the image). The script loads the pi SDK from the installed package and calls `DefaultResourceLoader.reload()` and `getExtensions()` with the same `cwd`, agent dir and layers as a session. Project trust is on, as Perry forces `defaultProjectTrust: "always"`. `PI_OFFLINE=1` is set, so discovery never installs a package: a missing package shows as not installed. Discovery runs extension code. The runner limits it: 20 s, a 384 MiB heap, 4 MiB of output, and it ends the whole process group.
- The answer (`ExtensionsInfo`) has for each extension: path, source, scope, `bundled`, flags (name, `boolean` or `string`, default, description), commands, tools and the optional `settings {key, schema}`. It also has the configured packages (`installed`, `version`), and the load errors and warnings. The runner drops flag names that are not `[A-Za-z0-9][A-Za-z0-9_-]{0,63}` or that are options of pi (`--model`, `--offline`, ...), and a settings key that is a key of the pi settings schema or `perryExtensionFlags`. The script reads the schema file with real paths and refuses a path that leaves the package.
- The runner caches the answer for 60 s for each `cwd`. `write_layers` and `sync_config` clear the cache.
- Flag values: the layer `settings.json` key `perryExtensionFlags` (`{"<flag>": true | false | "<text>"}`). The merge is the normal deep merge, so the workspace wins by flag name, and a workspace `false` wins over a global `true`. pi ignores the key.
- Flags at a pi start: the supervisor asks an `ArgsHook` at each process start (start, idle restart, reload). With no flag value, the hook runs no discovery. Else it uses the discovery cache, and it checks that no layer write happened during the run (the cache generation). It passes only a flag that an extension registers with the same type: a boolean `true` gives `--name`, a text gives one argument `--name=value` (so `-x` and `@y` stay values), anything else gives nothing. If discovery fails, pi starts with no extension flag, and the session gets a `notify` warning event. Reason: an unknown flag makes pi exit with code 1.
- REST: `GET /workspaces/{ws}/extensions?project=` (`View`) and `GET /extensions?workspace=` (instance admins; discovery needs a runner, so the Instance page names a workspace). A failed discovery is a 200 answer with the text in `errors`. An old runner gives 501 `runner_outdated`. The server removes `user:password@` from package sources, because a viewer can read the answer. The answer has no setting value and no flag value: clients read and write them with the config file API.
- UI: the "Extensions" pages in the workspace group and in the Instance group. They list the packages of the layer (add, remove, installed state), then one card for each extension with flag controls and the settings form (the `SchemaForm` widget), and one Save with `If-Match`. A user who cannot change the config files sees the extensions only. Changes apply to new sessions.
- Checked with pi 1.7.0: the SDK path works offline in about 1.5 s, an unknown settings key reaches `pi.getSettings()`, and `--unknown-flag` makes pi stop with `Unknown option`.

### 9.7 Fork from a message (design-v4 section 7.4)

- A user can start a new top-level session from a user message of a session: "Fork from here" (the prompt box of the new session is empty) and "Edit and resend" (the text of the message is in the prompt box). `POST /sessions/{s}/fork {entry_id}` answers the new `Session` and the `text` of the message. The server does not store the text.
- Pi facts (pi 1.7.0, checked with an offline pi and a mock model): `fork {entryId}` accepts only the id of a user message on the active branch (`get_fork_messages` lists them) and answers `{text, cancelled}`. An extension can cancel (`cancelled: true`, no text). Any other entry gives `success: false` with `Invalid entry ID for forking`. The answer has no file path: the runner reads the new `sessionFile` and `sessionId` with `get_state`. `fork` makes a new session in the same process. The new file has the entries before the chosen message, with the same entry ids. Pi makes a new session id, so the Perry session id is not the pi session id of a fork. A fork from the first message has no file until the first assistant message.
- Runner: the request `fork_session {session_id, cwd, parent_pi_session_file, entry_id, model, env}` → `session_forked {pi_session_id, pi_session_file, epoch, last_seq, text}`. The runner checks that the parent file is in the session directory and exists. It starts pi with `--session <parent file>` (not `--fork`: that start would make a full copy of the parent that nobody uses), sends `fork`, and keeps the same process as the process of the new session. The parent file does not change. The error codes are `fork_cancelled`, `invalid_input` (pi refused the entry), `not_found` (no parent file) and `unsupported` (an old runner). After an error no process and no session entry stay, and a file that pi made is removed.
- Places: a worktree session gets a new worktree and branch. The runner git op `worktree_fork {repo_path, worktree_path, branch, from_worktree_path}` makes them at the commit of HEAD in the old worktree. Uncommitted changes do not go with it, and the UI says so. The new worktree row has the base branch of the old one and the new commit as `base_commit`. A chat gets a new chat directory. A checkout session shares the project checkout, like each other checkout session.
- Server (`api/fork.rs`): the source lock first, then the lock of the new row (the lock order of section 9.2.2). The source is read again under the lock: it must not be archived or a child (409) and must have a pi file. The new session is top-level (no `parent_session_id`, no change of a child count). It has the project and the model of the source, the title "Fork of <title>" (a repeat gets " (2)", " (3)", ... so that the titles in the workspace differ), and `forked_from` (migration `0012`, no foreign key). If the runner fork fails, the server removes the pi process, the row, the new worktree or the new chat directory. It never touches the source. A lost HTTP answer loses the text, and the user can fork again (the call is not idempotent).
- Client core: `Message::User.entry_id` is the pi entry id of a user message on the active branch (the last entry and its `parentId` chain). A message that came from a live event has none. `SessionView::adopt_entry_ids` and `ClientStore::refresh_entry_ids` read the entries when the agent is idle and give the ids to those messages. `ClientStore::fork_session` makes the call and adds the new session to the store.
- UI: the hover row of a user message with an entry id has "Fork from here" and "Edit and resend". The pane emits `PaneEvent::Fork`; the shell calls the server, opens the new session and, for "Edit and resend", calls `restore_prompt`. A failure shows in the notice bar. Child panes, read-only panes, archived sessions and viewers (`my_role` is viewer) have no actions. A touch screen has no hover: a click or tap on a user or assistant message pins its action row (`SessionPane::active_row`); a tap on another message moves it, a tap on empty space in the transcript hides it.

## 10. Config layers

Pi has two layers: the agent dir and the project `.pi/` directory. Perry adds a workspace layer between them.

| Layer | Source of truth | How pi reads it |
|---|---|---|
| Global | `config_files` rows with scope `global` | Files copied to `/ws/.config/global/`. Referenced by absolute path from the generated `settings.json`. Global `AGENTS.md` goes into `/ws/.agent/AGENTS.md`. |
| Workspace | `config_files` rows with scope `workspace` | Files copied to `/ws/.config/workspace/`. Workspace `AGENTS.md` goes to `/ws/AGENTS.md`. Pi finds it when it walks up the parent directories. |
| Project | The repository (`AGENTS.md`, `.pi/`) | The pi project layer. |

`perry-layers` builds the generated agent dir:

- `settings.json`: the workspace settings merged over the global settings (deep merge for objects, workspace value wins for scalars). The resource arrays (`extensions`, `skills`, `prompts`, `themes`, `packages`) contain the absolute paths of both layers. It also sets `defaultProjectTrust: "always"`.
- `mcp.json`: the global and workspace files joined by server name under `mcpServers`. A workspace server replaces a global server with the same name (the whole entry). Other top-level keys: the workspace value wins. The file is written only when a layer has an `mcp.json`. Both layers must hold a JSON object, and `mcpServers` must be an object (a bad file gives 400 on `PUT`).
- `AGENTS.md`: the global context file.
- `models.json` (WI-140): the `providers` of the global and the workspace file, joined by provider id. A provider id in one layer only goes through as it is. For the same id, the workspace entry replaces the global entry as a whole (also its `models` and `modelOverrides`). For other top-level keys, the workspace value wins. If only one layer has the file, the bytes stay as they are. If a file is not valid JSON, or its `providers` is not an object, Perry does not merge: the workspace file wins as a whole, as before. A runner of the previous version does not merge (workspace file, else global file). Thus a provider that an admin adds in the Instance layer reaches all workspaces, also those with their own `models.json`. A workspace cannot hide an Instance provider (follow-up).
- `SYSTEM.md`, `APPEND_SYSTEM.md`: the workspace file if it exists, else the global file.
- `auth.json`: generated from the workspace secrets and the global secrets. The runner keeps a list of the providers that Perry owns. Entries that Perry does not own (for example OAuth logins) stay.
- The other files of the agent dir (for example `trust.json`) stay in place.

Secret names (WI-018):

- `provider.<name>`: an API key. It goes into `auth.json`.
- `git.<host>`: a git credential (`user:password` or a token). The runner writes it to a credential file (mode 0600). Its own git operations and the git of pi sessions use it, through `GIT_CONFIG_*` variables that name the file (the variables hold no secret). The image also has `gh` with `GH_CONFIG_DIR=/ws/.config/gh`, and the system git config uses `gh` as the helper for github.com. The `gh` helper runs first and gives nothing when `gh` is not signed in, so the secret still works. See `docker/runner/README.md`.
- `ssh.<name>`: the private key of an SSH key (WI-164, `docs/design-v11.md` section 3). Only the SSH key routes write it. The secret routes hide it and refuse writes, and it never goes to the runner as a provider key or a git credential.
- `perry.*`: reserved for Perry (for example `perry.runner_token`). The API hides these names and rejects writes.

Pi settings endpoints (WI-057). The writes stay on the config file API.

- The runner request `pi_schemas` reads `schemas/settings.schema.json` and `schemas/models.schema.json` from the pi package (found from `pi_bin`), and the version from `package.json`. It starts no pi process. An old runner answers `unsupported`, and the server answers 501.
- `GET /workspaces/{ws}/pi/settings-schema` (`View`) gives the schema and a Perry note for each top-level key (`hidden`, `forced`, `group`, `warning`). The table is in `perry-server` `api/pi_settings.rs`. The server keeps the schema for each runner image for one hour.
- `GET /workspaces/{ws}/pi/settings` needs the config edit right. It gives the global value, the workspace value and the merged value for each key. Global values show only for keys that the schema knows. Merged values come from the same merge as the generated `settings.json`. A value whose key name contains `key`, `token`, `secret`, `password` or `auth` shows as `"<redacted>"` (exceptions: `reserveTokens` and `keepRecentTokens`). The global `mcp.json` never shows.
- `GET /pi/settings` (instance admins) gives the global `settings.json` object without redaction.
- Write format: the full `settings.json` as plain JSON, two-space indents, sorted top-level keys, a final newline, all unknown keys kept. Use `If-Match`.
- The server never sends the pi RPC commands `set_steering_mode`, `set_follow_up_mode`, `set_auto_compaction` and `set_auto_retry`. They write `/ws/.agent/settings.json`, which Perry generates. A test checks the server source.

Model providers (WI-139). The page Settings > Model providers (workspace group, and Instance group for admins) edits the custom providers in `models.json` of one layer. It uses the config file API and the secret API. It adds no new storage.

- Format: pi 1.7 `models.json` (`providers.<id>` with `name`, `baseUrl`, `api`, `headers`, `models`, and more). The page writes only the fields of its form in `providers.<id>`. All other content stays: other providers, `modelOverrides`, unknown fields of a provider and of a model, and the order of the keys. The page writes `apiKey` only as the placeholder `"none"` (see "No key needed" below), and it removes an `apiKey` only when its value is exactly that placeholder. A file that is not valid is not changed (the user fixes it in Config files).
- Key: the secret `provider.<id>` of the same layer, with the same `<id>` as in `providers`. Perry writes it to `auth.json`. Pi (checked in 1.7.0) uses a credential of `auth.json` before the `apiKey` of `models.json`, so a custom provider needs no `apiKey` in the file. The page shows only if the key is set. A workspace secret replaces a global secret with the same name.
- Global secrets: `GET /config/global/secrets`, `PUT|DELETE /config/global/secrets/{name}` (instance admins). They have the same rules as the workspace secrets and send no value back. A change pushes to all runners.
- No key needed (WI-140): pi 1.7 lists the models of a `models.json` provider only when the provider has a key (checked on a live server: with `auth.json` = `{}` and no `apiKey`, `pi --list-models` says "No models available"; with `"apiKey": "none"` it lists the model). The form has two choices: "The server needs a key" (the secret, as before) and "No key needed". The second choice writes the placeholder `"apiKey": "none"` into `providers.<id>` of the file. Decision: the placeholder is in the file, not in `auth.json`. This needs no runner or wire change, so an old runner works. It stays visible in the raw editor. A secret still wins, because pi reads `auth.json` first. Rules:
  - The page owns an `apiKey` only when its value is exactly the string `none`. Any other value (a literal, `$NAME`, `!command`, an empty or non-string value) is the user's and stays for both choices. The page then hides the choice.
  - "No key needed" adds the placeholder when the provider has no `apiKey`. "The server needs a key" removes the placeholder, and keeps any other value.
  - The choice "No key needed" clears a key that the user typed and does not delete a stored secret. The form says that the secret has priority.
  - A provider with no `apiKey` in the file and no secret in the layer shows the warning "Pi shows no models for this provider until it has a key", with the button "Use no key". The button is one conditional write (`If-Match`) that adds only the placeholder. The page cannot see a global secret from a workspace page, or a pi login. Thus the warning can be a false alarm, and its text says so. A user without the secret right does not know the secrets, so the page shows no warning for them.
  - After a save the message says that new sessions use the change at once and that a running session needs `/reload` or a restart. Pi reloads `models.json` and `auth.json` when `/reload` runs (and `/model` re-reads the file, as pi docs say). This was not tested on a live session.
- Layer rule (WI-140): the runner joins the `providers` of the Instance `models.json` and the workspace `models.json` by id (see above). A workspace provider with the same id replaces the Instance provider. The workspace page lists the Instance providers in a read-only block "From the Instance" and says which one a workspace provider replaces. Only an admin can read the Instance files, so another user sees no such block (the text of the page still says that Instance providers apply). Keys follow the same rule: the server merges the global and workspace secrets by name (the workspace value wins) before it sends them, so a global key `provider.<id>` reaches `auth.json` of every workspace.
- List models: `POST /workspaces/{ws}/pi/provider-models` with `{base_url, api_key?}` gives `{model_ids}`. It needs the config edit right. The server sends the runner request `list_provider_models {base_url, api_key?}`, and the runner does `GET <base_url>/models` (no redirect, no proxy, 10 s, 1 MiB, OpenAI format `data[].id`). The runner can reach private hosts. This is on purpose, so the right is limited to users who can change the config. The client sends a key only when the user types one and turns on "Send the key". A stored key is never read for this call. An old runner answers `unsupported`, and the server answers 501. An error of the endpoint gives 502 with the code `provider_models_failed`.
- When a change applies: the write pushes the layers to the runner, which builds the agent dir. New sessions and the model list of the workspace use the change at once. Pi reads `auth.json` only when it starts (checked in the pi 1.7 package: the credential store loads the file in its constructor), and RPC has no reload command. So a running pi process does not see a new key: a prompt then fails with "No API key found for the selected model". Fix (WI-140): when a push changes `auth.json` or `models.json` of the agent dir, the runner marks all sessions as stale (`SessionSupervisor::config_changed`). The next command that needs a process stops a stale process that is idle (no turn, no command in flight, no dialog) and starts a new one on the same session file, before the command runs. A process that works a turn is never cut: it stays stale, and the first command after the turn restarts it. A push that changes no startup file (for example a context file) restarts nothing. A missing `auth.json` counts as `{}`. A runner of the previous version does not do this; there `/reload` or a restart still applies. The wire does not change.
- Model discovery (WI-141). A built-in provider (for example `openai`, `anthropic`) needs only its key: pi has its models and their metadata (bundled catalog, newer data from `pi update --models`). A custom OpenAI-compatible endpoint can discover its models. Pi 1.7 has no such option in `models.json` (`models` lists models by hand), so the Perry pi extension (`docker/runner/pi/perry/discovery.ts`) does it with `pi.registerProvider`.
  - Storage decision: the providers are in a Perry file, `perry-providers.json`, in the layers, and not in `models.json`. The pi schema of `models.json` does not refuse unknown fields (checked in 1.7.0: the TypeBox objects have no `additionalProperties: false`), but pi also reads a `models.json` provider as a provider of its own, and it composes `models.json` above an extension provider. A second meaning for the same entry would be fragile, and a pi update could change it. A Perry file is read only by Perry, and an old runner and an old extension ignore it.
  - Layer rule: the same as for `models.json`. The runner joins the `providers` of the global and the workspace file by id (`perry_layers::merge_models`, the workspace entry replaces the global entry as a whole) and writes `.agent/perry-providers.json`. A change of this file restarts an idle pi, like `auth.json` (`startup_files`), because the extension reads it at start. A provider id must be in one of the two files only: the page checks this.
  - Format of a provider: `name`, `baseUrl`, `api`, `headers`, `key` (`"none"` for a server that needs no key, else the secret `provider.<id>` of `auth.json`), `defaults` (`contextWindow`, `maxTokens`, `reasoning`, `imageInput`), `include` and `exclude` (case-insensitive patterns with `*` and `?`; an empty `include` allows all ids; a provider without `exclude` uses the default list `*embed*`, `*tts*`, `*whisper*`, `*dall-e*`, `*moderation*`, `*image*`, `*realtime*`, `*audio*`, `*transcribe*`; see "Default excludes" below), and `overrides` by model id (`name`, `contextWindow`, `maxTokens`, `reasoning`, `imageInput`). The file never holds a key.
  - At the load of the extension, for each provider: read the key from `auth.json` (a provider that needs a key and has none is skipped, with a warning), `GET <baseUrl>/models` (10 s, no redirect, 4 MiB), map the metadata, filter, and call `pi.registerProvider(id, {name, baseUrl, apiKey, api, headers, models, refreshModels})`. The key goes to pi as a literal with `$` and a leading `!` escaped. A failed fetch never stops pi: the extension uses the last good list from `<agent dir>/perry-model-cache-<hash of the id>.json` (one file for each provider, so that two pi processes never write the same file; it is used only for the same base URL), else it registers no models. It writes the problem to stderr and shows it as a warning in the UI of pi at `session_start`. The cache holds only metadata of the endpoint: no key and no header.
  - Metadata, for each field of a model, in this order: the override of the user, the field of the endpoint, the pi catalog (WI-142, see below), the default of the provider, a fallback (context window 128000, max output 16384, no reasoning, text only). Forms of the endpoint (each checked in the docs of the server): OpenRouter `GET /models` (`name`, `context_length`, `top_provider.max_completion_tokens`, `architecture.input_modalities` with `image`, `supported_parameters` with `reasoning`), vLLM `GET /v1/models` (`max_model_len`), llama.cpp server `GET /v1/models` (`meta.n_ctx_train` and `architecture.input_modalities`), LM Studio `GET <origin>/api/v0/models` (`max_context_length`, `type` `vlm` for images, `type` `embeddings` is not a chat model; Perry asks it only when the standard answer has no context window at all). Not supported: llama.cpp `/props` (the runtime `n_ctx`; it needs a second request and the `n_ctx_train` of `/v1/models` is the model limit) and Ollama `/api/show` (one POST for each model).
  - The pi catalog (WI-142). Most endpoints (OpenAI-compatible proxies) give only the ids. WI-141 said that an extension cannot read the pi catalog. This was wrong for pi 1.7.0: the docs of pi (`extensions.md`, "Available Imports") list `@earendil-works/pi-ai/providers/all` as a package that pi maps for extensions, and it exports `getBuiltinProviders`, `getBuiltinModels` (chat models), `getBuiltinImageModels`, `getBuiltinClassifierModels` and `getBuiltinModelDataGeneratedAt`. Checked with the real pi: `await import(...)` in the async factory works, also with no `node_modules` next to the extension. The `ctx.modelRegistry` of an event also shows the merged catalog, but the factory has no `ctx`, and the provider must register in the factory.
    - Loading: one dynamic import at the start of the discovery part (tests have no pi, so they give a fake module). A failed import gives an empty catalog and one warning; the models then get the data of the endpoint and the defaults, as before.
    - The overlay of pi.dev: pi saves it in `<agent dir>/models-store.json` (`{ "<provider id>": { models, lastModified, checkedAt, etag } }`, written by `pi update --models` and the refresh of pi). Pi uses an entry only when its `lastModified` is newer than `getBuiltinModelDataGeneratedAt()`, and merges it over the built-in list by type and id. Perry reads the file with the same rule. This file format is internal to pi (the type `ModelsStoreEntry` is public in pi-ai, the path is not), so the read is best effort: a missing or bad file means no overlay. Perry reads it again at each refresh of the model list.
    - Match of a discovered id to a chat model: (1) the same id (`vendor/model` also tries that provider, then the id without the vendor); (2) else the id without one final suffix `-xhigh`, `-high`, `-medium`, `-low`, `-minimal`, `-max` or `-thinking` (the model is marked as reasoning) or `-fast` (a variant, no mark); a real id that ends in `-fast` matches in step 1 first; dates and `-preview` are not suffixes. Several providers with the same id: the provider that the id names (`gpt-*` and `o<digit>*` to `openai`, `claude-*` to `anthropic`, `gemini-*` to `google`, the vendor of `vendor/model`), else the first provider by name. No match: the defaults.
    - From the match Perry takes `name` (a suffix is added: `Claude Sonnet 5.5 (high)`), `contextWindow`, `maxTokens`, `reasoning`, `input` (`image`) and `cost`. The cache keeps only the data of the endpoint; the catalog applies when the models are built, so a new catalog changes cached models too.
  - Default excludes (WI-142). The default list is `*embed*`, `*tts*`, `*whisper*`, `*dall-e*`, `*moderation*`, `*image*`, `*realtime*`, `*audio*`, `*transcribe*`. There is no `*search*` pattern, because search variants are chat models. With the default list, an id that the catalog knows only as an image or classifier model is also left out. The page wrote the WI-141 list (five patterns) into existing files, so a list that equals the old or the new default (in any order) counts as the default and gets the new list; any other list is the choice of the user and is the only rule (no catalog rule). With the default list, an include pattern that names one id (no `*`, no `?`) keeps that id. A wildcard include such as `gpt-*` does not, because it would bring the image models back. The page preview applies the same list and include rule, but it cannot see the catalog.
  - `refreshModels`: pi calls it for the model picker. A provider starts at most one request in five minutes (a failed request waits too), and calls at the same time share one request. A failed or cancelled refresh keeps the last list.
  - The page: a new provider has the choice "Discover from the endpoint" (default) or "List by hand". A discovery provider has the same key choice, the defaults, the id filters and a table of overrides (an unchecked box leaves a capability to the endpoint). "List models" feeds a preview that shows the ids that the filters keep and the overrides. The preview does not show the metadata of the endpoint: the runner answer has only ids (a wire change in seven crates was not worth a second copy of the mapping in Rust). The mode of an existing provider does not change; remove it and add it again.
- A failed push is retried: the server pushes the full state again each time a runner connects (`RunnerConnectHook`), and a config write whose push failed answers `x-perry-sync: pending`. A push that fails because the connection shuts down while the runner restarts logs a warning, and the next connection pushes again.

Environment settings (WI-149, design v9 section 11). Perry has environment variables at two levels, the instance and the workspace. The API is `GET|PUT /config/global/env` (admin) and `GET|PUT /workspaces/{ws}/env` (`View` to read, owner or admin to write). The types are in `perry-protocol` `env_settings.rs`.

- The server merges the instance rows and the workspace rows (a workspace value replaces the instance value, `unset` removes it) and replaces `{WORKSPACE}` with the workspace id (`{{WORKSPACE}}` gives the literal text). `${NAME}` stays in the value: the target expands it.
- The push: `sync_config` carries the effective map in the new field `env` (a server that is older sends none, and the runner then keeps its map). The server reads the settings inside the push lock of the workspace, so a push is always the full state. A change of a level pushes the workspace (workspace level) or all workspaces (instance level), with the header `x-perry-sync`. A runner that connects gets the map with the other layers.
- The runner (`env_settings.rs`) keeps the map. At each start of a pi process (sessions, delegates, side chats, the short processes for models and commands) and each new terminal it expands `${NAME}` with its own process environment and `PERRY_CACHE_DIR=<ws root>/cache` (`/ws/cache` in the container). The settings are the lowest layer: the environment that the runner sets for a pi process (agent dir, git helper, delegate variables) wins. The runner drops the names that Perry owns again. A map that differs from the old map marks the idle pi processes stale (`SessionSupervisor::config_changed`, as for a changed `auth.json`). Open terminals keep their environment.
- An executor gets the effective map in the new field `env` of `exec_start` and `terminal_open`. The order of the environment is in `docs/executors.md`.
- Migration `0149_env_settings.sql` is additive. The revisions of the levels are in `env_revisions`: each level has its own counter, and an empty list keeps its revision.

A config or secret write returns the header `x-perry-sync: ok` or `pending`. `pending` means that the push to the runner failed; the next runner connect pushes again.

When a layer changes, the server sends the new files to the runner. The runner writes them and builds the agent dir again. New sessions get the change at once. Live sessions get it after `/reload` or a restart.

Verified with pi 1.7.0 (WI-005):

- The AGENTS.md walk does not stop at the git root. It goes up to the filesystem root. Thus `/ws/AGENTS.md` loads from a project checkout and from a worktree.
- Pi joins context files in this order: the agent dir file first, then from the outermost directory to the innermost. The result is global, then workspace, then project.
- Pi collects project `.agents/skills` only from the cwd up to the git repository root. Pi reads `.pi/` only in the cwd. Thus workspace skills must come from the `skills` setting with absolute paths, as the generator does. A worktree has its own `.pi/` and `.agents/skills`, because they are tracked files.

## 11. Projects, sessions and worktrees

- Add a project with a git URL (clone) or an empty repository (init). The runner does the git work. Init makes an empty first commit (`Perry <perry@localhost>`), so a worktree has a base.
- Git credentials (deploy keys or tokens) are workspace secrets.
- A new session has a mode:
  - `checkout`: the session runs in `/ws/projects/<project>/`.
  - `worktree`: the runner runs `git worktree add -b perry/<slug> /ws/worktrees/<project>/<slug> <base>`. The session runs in the worktree.
- If the base branch has no commit (for example a clone of an empty remote), the worktree request fails with `409 base_not_commit`.
- A project can have no commit (an old `git init` project, or a clone of an empty remote). To repair it, the client calls `POST /projects/{p}/initial-commit`. The runner makes the same empty first commit as init, and only if HEAD has no commit. The answer is `{created}`: `false` means the project already had a commit. The draft session offers this call after a `base_not_commit` error.
- A chat is a session without a project (`project_id` is null). `POST /workspaces/{ws}/sessions` makes it (`UseSessions` right, same idempotency and `prompt_error` rules as the project create). The server makes a slug, asks the runner for the empty directory `/ws/chats/<slug>/` (runner request `chat_dir`, operation `create`), stores it as `cwd` and starts pi there. The directory is not a git repository, and a chat has no worktree and no schedule.
  - Rights come from `sessions.workspace_id`: every session endpoint finds the workspace through the session row, never through a project. The Files API and the terminals use the `cwd`. `GET /sessions/{s}/changes` answers `409 not_a_repository` and `worktree-status` answers `null` for a chat; the UI shows only "All files".
  - Archive keeps the directory (a restore needs it, and it is small). Delete of an archived chat first removes its delegates in the runner (they share the directory), then the directory (`chat_dir` `remove`, by slug), then the rows. If the directory cannot go, the row stays and a second delete tries again. Delete of a delegate or a side chat never removes the directory. A side chat of a chat works in the same directory.
  - If the start of pi fails, the server removes the row and the directory.
- Pi stores the cwd in the session and never changes it. So one worktree belongs to one session.
- To archive a session, the client calls the API. The runner removes the worktree. It keeps the branch if the branch has commits that are not merged into the base branch. It deletes the branch if the base branch has all its commits.
- At create time the runner resolves the base once and makes the branch at that commit (`git worktree add -b <branch> <path> <commit>`). The server stores the commit in `worktrees.base_commit`.
- To restore an archived worktree session (`PATCH /sessions/{s}` with `archived: false`), the server asks the runner for a `worktree_restore`, because pi resumes the session file in the same `cwd`. One lock for each session serializes restore, archive and delete. The runner:
  - does nothing if the path is already a worktree of the session branch (a repeated call);
  - fails with `worktree_path_exists` if the path exists and is something else (the server answers 409);
  - adds the worktree on the branch if the branch exists (`restored_from: "branch"`);
  - else makes the branch at `base_commit` (`"base_commit"`). If the row has no `base_commit` (it is from before migration `0006`), or the commit is gone, it uses the current tip of the base branch (`"base_tip"`). If the base branch is gone, it fails with `base_missing` (the server answers 409).
  The server clears `worktrees.removed_at` and `sessions.archived_at` in one transaction after the worktree exists, so a retry after a failure is safe. The answer carries `restored_from`. For `base_tip` the UI shows a note: the files can differ from the old state.
- The client shows for each worktree session: the branch, the commits ahead and behind the base, and the number of changed files (top bar). `GET /sessions/{s}/worktree-status` gives them from the runner git operation `status`. The client asks again when the session opens, after the tool calls that reload the Files tab (`edit`, `write`, `bash`), and when the worktree appears or goes away.

## 12. Scheduled tasks

- A schedule belongs to a workspace and to one project (see the v1 decision below).
- `perry-scheduler` calculates `next_run_at` with the `croner` crate and the schedule time zone.
- The server checks due schedules every 15 seconds. For each due schedule it:
  1. applies the `overlap` rule (`skip`, `queue` or `parallel`) against the open runs,
  2. creates a `schedule_runs` row,
  3. asks the runner to start a session with `trigger = schedule`,
  4. sends the prompt,
  5. calculates the next `next_run_at`.
- After downtime, the `catch_up` rule decides: `skip` the missed runs, or `run_once` for all of them.
- A scheduled run is a normal session. It shows in the session list, and users can continue it.
- `POST /schedules/{id}/run` starts a run now.
- Notifications: a client event in v1. An ntfy or Gotify target can come later.
- Run outcomes: empty while the run is open, then `success`, `failed`, `skipped` or `cancelled`.
- A run ends when its session settles. If the scheduler never saw the session run, the run ends as `success` after `unseen_run_timeout_secs` (default 300), so that a lost event cannot block the `skip` and `queue` rules for ever.
- Each claimed run records the server process token (`claimed_by`). At startup, the server ends open runs of other processes as `failed`. It does not start them again, because pi can already have the prompt.
- A `fixed_branch` schedule checks out its branch in the project checkout (runner op `checkout`) before the session starts. The run fails with 409 if a session in the checkout is busy, if the tree has changes to tracked files (`dirty_tree`), if another worktree has the branch (`branch_in_use`) or if the branch exists nowhere (`branch_missing`). A branch that only `origin` has is fetched. One lock for each project serializes these runs. The schedule API checks the branch name against the git rules.
- "Run now" follows the `overlap` rule. With `skip` or `queue` it returns 409 while a run is open. It does not change `next_run_at`.
- v1 decision: a schedule must have a project. The API rejects a schedule without a project.
- The `[scheduler]` config section sets `enabled`, `tick_interval_secs` (15), `catch_up_grace_secs` (60) and `unseen_run_timeout_secs` (300).

## 13. Clients

### 13.1 Client core

- `perry-client-core` keeps a list of servers in a local SQLite file. The desktop app stores it in the OS data directory.
- It runs one connection actor for each server. The actor owns the HTTP client and the WebSocket. It reconnects with backoff and resyncs (section 9.2).
- All IDs in the client are pairs `(server_id, id)`.
- It caches workspaces, projects, sessions and recent session entries. The session list opens from the cache and then updates.
- It exposes a state model and commands to the UI. It does not depend on GPUI.

### 13.2 UI

- Sidebar tree: Server → Workspace → Project → Session.
- A merged "Active" view and a merged "Recent" view across all servers.
- Session view: message stream with tool calls, a prompt box with prompt, steer and follow-up, model and thinking controls, extension UI dialogs, and worktree status.
- Chats: the draft project list starts with "No project (chat)" (the draft then has no mode and no base branch). The sidebar card of a chat has a chat icon and the text "Chat" in place of the project initial and name. The project filter has a "Chats" row (the stored filter holds a reserved project ID, `chats_id()`, for it). The Files tab of a chat shows only "All files".
- Workspace settings: members, projects, schedules, config layer files, secrets.
- Instance admin: global config layer, users.
- Use GPUI alone, with Perry's own small widgets (WI-008 decision). Do not use `gpui-kit`: it uses its own `gpui-pre` snapshot, so it cannot share one Zed revision with the web build.
- Pin Zed revision `11e4141daab052916566e2f617f128b15b5b7d1c` for the desktop and web builds. It needs Rust 1.100.0.
- The UI crates are a separate Cargo workspace in `ui/`, with its own `rust-toolchain.toml` (1.100.0) and lock file. Thus the server, the runner and the runner image do not fetch or build Zed. The UI crates use `perry-client-core` and `perry-protocol` through path dependencies.
- GPUI static text cannot be selected. The message list needs a selectable text widget of its own.

### 13.3 Web build

- The web app is the same `perry-ui` crate built for `wasm32-unknown-unknown` with the `gpui_web` platform (WebGPU). It connects to one server, the origin.
- WI-008 results (Nov 2026): stable Rust 1.100.0 is enough (no nightly, no threads, no cross-origin isolation). The spike wasm file is 7.3 MB raw, 2.0 MB with Brotli. Typing, paste, copy, scroll, resize and a simulated IME work in Chrome. There is no browser accessibility tree, and fonts must be bundled (with the `EmojiAndCjk` canvas fallback on).
- Server (WI-017): `[web] dir` names the directory of the build (in the image: `/usr/share/perry/web`). The server serves it at `/` and below, and `/api/...` keeps priority (an unknown API path is a JSON 404). The server does not start if the directory has no `index.html`; without `dir`, `/` is a 404 page that says the web app is not installed.
- `index.html` needs a session: a page load without one gets the login redirect (section 6.4). The other files are public, because they are app code and the browser loads them before it has data. An unknown path that is not a file gets `index.html` if the request accepts `text/html`; other requests get a 404. `ui/web/build-web.sh` gives the JS glue and the wasm file content-hashed names (`<name>.<12 hex digits>.<ext>`). A file with such a name gets `Cache-Control: public, max-age=31536000, immutable`. All other files, `index.html` and the fall back page get `Cache-Control: no-cache`. All files have `Last-Modified`, and the server uses `.br` and `.gz` files next to them when the client accepts these. The web app calls `/api/v1/...` and `/api/v1/ws` with the session cookie from the same origin, so the origin check of section 6 passes when the public URL equals `base_url`. Dev mode has no browser login, so the web app needs OIDC mode. A web client on another origin (the hosted client) signs in with `client=hosted` and PKCE, calls the API with CORS and a bearer token, and opens `/api/v1/ws` with the subprotocols `perry.v1` and `perry.bearer.<token>`. See `docs/design-v7.md` section 7.
- Decision gate before WI-017: a human checks a real IME, trackpad scroll, Safari, Firefox and mobile browsers (see `spikes/gpui-web/REPORT.md`, "Human checks"). If these fail, the fallback is a web UI in Leptos on top of `perry-client-core`.

## 14. API outline

All REST paths start with `/api/v1`. The exact types live in `perry-protocol`. Config and secret writes return the header `x-perry-sync: ok|pending` (section 10). The crate README (`crates/perry-protocol/README.md`) is the reference for the wire format. If this section and the README do not agree, the README is correct.

Common shapes:

- An error body is `{code, message}`.
- A list response is `{items}`.
- The `entries` cursor is an opaque string.
- Pages of the history (WI-136): pi answers `get_entries` with all entries in one message, and a session file of 59 MB made an answer over the frame limit of the runner link (16 MiB). Paging is opt-in. `GET /sessions/{s}/entries?paged=true` (or with `before`, and without `since`) sends `perry_page_bytes` (4 MiB) in the pi command, and `before` when the client passes it. A request without these gets all entries, so an older client still sees the whole history. The runner (`entries_page.rs`) cuts the answer of pi to the newest entries before `before` that fit the size, with at least one entry. It sets `data.paged: true` and `data.next_before` (the id of the first entry of the page, `null` at the start of the history). The response has `paged` and `next_before`. `epoch`, `last_seq` and `queue` are those of the newest page. The client (`ApiClient::entries`) loads all pages and joins them. A runner without paging ignores the keys and sends all entries without `paged`, so the client treats the answer as complete. `since` keeps its old meaning and asks for no page. A page is not smaller than one entry, so a single entry over 15 MiB still gets `message_too_large`. The boundary of a page always has an entry id (an entry without an id joins the page). Open follow-up: the UI loads all pages at once, not on scroll, and pi still builds the full answer for each page.
- Limits of the runner link (WI-136): a message over a limit closes the link and all sessions of the workspace with it. Two rules keep it open. A sender refuses a message over 15 MiB (`MAX_LINK_MESSAGE_BYTES`, under the 16 MiB frame limit of an older peer). The runner then sends the error `message_too_large` for a request, and a small `perry_event_too_large` event with the same `seq` for an event (a replay would send the big event again and loop). Both ends read up to 256 MiB (`link.rs`), so a peer without the rule does not close the link. The client and the runner log the reason of a read error at WARN. A lost link gives 502 `runner_disconnected` (before: 504 `runner_timeout`). The outcome of the request is still unknown.
- A prompt image is base64 data with a `mime_type`.

```
GET  /auth/login?client=web|desktop&redirect=…&state=…
GET  /auth/callback
POST /auth/token                       desktop code → token
POST /auth/logout
GET  /me
GET  /version                          {service, version, protocol}

GET|POST          /workspaces
GET|PATCH|DELETE  /workspaces/{ws}
POST              /workspaces/{ws}/recreate      admin only; new runner container, same volumes
                                                 (Workspace has `runner_image_outdated?: bool` from the last image check)
GET|POST          /workspaces/{ws}/links         {items: [WorkspaceLink]} / link another workspace {workspace_id}; View / owner of both, or admin
                                                 (400 `self_link`, 404 unseen workspace, 409 `already_linked`; sends `workspace_links_changed` to both)
DELETE            /workspaces/{ws}/links/{id}    owner of either workspace, or admin; 204
GET|POST          /workspaces/{ws}/members
PATCH|DELETE      /workspaces/{ws}/members/{user}
GET|POST          /workspaces/{ws}/projects
GET|PATCH|DELETE  /projects/{p}
GET               /workspaces/{ws}/session-marks {items: [SessionMarks]} of the caller
GET               /workspaces/{ws}/models        {items: [ModelInfo], default?}; View; 502 for a pi failure
GET               /workspaces/{ws}/commands?project=  {items: [{name, description?, source: extension|prompt|skill|builtin}]}; View.
                                                 Short pi process, cached 60 s for each cwd; `project` makes the cwd the project path.
GET               /workspaces/{ws}/extensions?project=  {extensions, packages, errors, warnings}; View; failed discovery is 200 with `errors`; 501 for an old runner
GET               /extensions?workspace=         the same for the runner of a workspace; instance admins
GET               /workspaces/{ws}/pi/settings-schema  {pi_version, schema, perry: {key: {hidden, forced?, group, warning?}}}; View; 501 for an old runner
GET               /workspaces/{ws}/pi/settings   {values: {key: {global?, workspace?, merged?}}}; config edit right; redacted
GET               /pi/settings                   {settings: {…}} global layer; instance admins; not redacted
POST              /workspaces/{ws}/pi/provider-models  {base_url, api_key?} → {model_ids}; config edit right; 501 for an old runner; 502 when the endpoint fails (WI-139)
PUT               /sessions/{s}/marks            {settled?, seen?} → SessionMarks; View right
POST  /projects/{p}/initial-commit     (editor or owner) -> {created}

GET   /workspaces/{ws}/sessions?project=&status=&trigger=&archived=&parent=&include_delegates=   {items, hidden_private?}; no private session of another user; `hidden_private` (admin only) counts them
POST  /projects/{p}/sessions           {mode, base_branch?, title?, model?, prompt?, thinking?, client_request_id?, private?} → Session + prompt_error? (201; 200 for a repeated client_request_id)
POST  /workspaces/{ws}/sessions        {title?, model?, prompt?, thinking?, client_request_id?, private?} → a chat: Session with project_id null + prompt_error? (201; 200 for a repeat)
GET|PATCH|DELETE /sessions/{s}         PATCH {title?, archived?, private?} (`private: false` only, owner only) → Session + restored_from? (branch|base_commit|base_tip|existing; set when a restore made the worktree again).
                                       Restore errors: 409 worktree_path_exists, 409 base_missing, the usual runner codes.
GET   /sessions/{s}/delegates          the delegate sessions of a session, oldest first
GET   /sessions/{s}/children?archived= the delegates and side chats of a session, newest first; View right
POST  /sessions/{s}/side-chats         {prompt?, client_request_id?} → Session + prompt_error? (201; 200 for a repeat); UseSessions right.
                                       409 if the parent is archived or is a child itself; 409 for a client_request_id of another session.
POST  /sessions/{s}/fork               {entry_id} → Session + text (201); UseSessions right. A new top-level session from a user message (section 9.7).
                                       409 if s is archived, a child, or has no pi file yet; 409 fork_cancelled (an extension cancelled);
                                       409 invalid_entry (pi does not accept the entry); 501 runner_outdated.
POST  /workspaces/{ws}/imports         body: a `perry-import-v1` tar file (`docs/import-format.md`) → {sessions: [{key, session_id}], warnings, source} (201); UseSessions right.
                                       Imports all threads (WI-129, WI-130). Each thread becomes an idle session with its pi file and original times. Roots and forks get a worktree. Delegates and side chats use the directory of the parent and have the links of the thread tree.
                                       The body limit is `api.max_import_bytes` (256 MiB by default; the environment variable `PERRY_API_MAX_IMPORT_BYTES` sets it; the runner gets it as `max_session_bytes` of the session `put`): 413 too_large. 400 invalid_bundle (the validator codes are in the message),
                                       400 project_not_found (a root has no project with its git remote in the workspace; the route makes no project), 409 ambiguous_project,
                                       409 already_imported (the thread has the same `source.app` and `source_id` as a session of the workspace), 501 runner_outdated.
                                       All or nothing: a failure removes the rows, worktrees and files of this request.
(Thread links have no route of their own: `links` is a field of the prompt and create requests, and `Session.links` shows them. Section 9.2.3.)
GET   /sessions/{s}/entries?since=|paged=|before=  {entries, cursor, paged?, next_before?, epoch?, last_seq?, queue?: {steering, follow_up}}
POST  /sessions/{s}/prompt             {text, behavior: prompt|steer|follow_up, images?}
POST  /sessions/{s}/abort
POST  /sessions/{s}/model              {provider, model_id, thinking?}
POST  /sessions/{s}/ui-response        {request_id, value|confirmed|cancelled}
POST  /sessions/{s}/compact            {instructions?} → {summary, tokens_before?}; UseSessions. Events: compaction_start, compaction_end.
GET   /sessions/{s}/stats              {stats?: SessionStats}; View. The server keeps the last `stats` event in memory.
POST  /sessions/{s}/bash               {command, exclude_from_context?} → {output, exit_code?, cancelled, truncated}; UseSessions.
                                       Waits until the command ends. Live output: `bash_execution_update` events.
POST  /sessions/{s}/bash/abort         UseSessions. No process: nothing to do (200).
POST  /sessions/{s}/queue/clear        → {steering: [..], follow_up: [..]}; UseSessions. The texts go back to the prompt box.
POST  /sessions/{s}/retry/abort        UseSessions
POST  /sessions/{s}/export             → {path}; UseSessions. pi writes `/ws/.perry/exports/<session>.html`.
GET   /sessions/{s}/export.html        the file as an attachment (View); 404 until an export exists; 413 over 8 MiB
POST  /sessions/{s}/reload             restart the idle pi process on the same file; UseSessions. 409 `busy` while the agent
                                       runs, compacts, runs a command or waits for a dialog answer.
                                       An old runner gives 501 `runner_outdated` for all the endpoints of this block.
GET   /sessions/{s}/files?path=        {items: [{name, kind, size}], truncated}   (View)
GET   /sessions/{s}/files/content?path=  {path, size, binary, too_large, text}    (View)
GET   /sessions/{s}/changes            {items: [{path, status, old_path?, additions?, deletions?, binary}]}   (View)
GET   /sessions/{s}/changes/diff?path= {path, diff, truncated}                    (View)
GET   /sessions/{s}/worktree-status    {status: {branch, ahead, behind, changed_files} | null}   (View)
                                       null: no worktree (or removed). 409 status_unavailable: git failed (for example the base branch is gone).

GET|POST          /workspaces/{ws}/schedules
GET|PATCH|DELETE  /schedules/{id}
POST              /schedules/{id}/run
GET               /schedules/{id}/runs

GET             /config/global/files
GET|PUT|DELETE  /config/global/files/{path}
GET             /workspaces/{ws}/config/files
GET|PUT|DELETE  /workspaces/{ws}/config/files/{path}
GET             /config/global/dotfiles             instance admins (WI-166, design v11 section 4)
GET|PUT|DELETE  /config/global/dotfiles/{path}
GET             /workspaces/{ws}/dotfiles           owners and admins; the entries, the inherited files and the effective files
GET|PUT|DELETE  /workspaces/{ws}/dotfiles/{path}
GET             /config/global/secrets              names only, never values; instance admins (WI-139)
PUT|DELETE      /config/global/secrets/{name}      instance admins (WI-139)
GET             /workspaces/{ws}/secrets            names only, never values
GET|PUT|DELETE  /workspaces/{ws}/secrets/{name}

GET  /proxy/authorize?host=…           issues a single-use grant for a proxy host (section 8.3)

POST /sessions/{s}/terminals           {cols, rows} -> Terminal (Edit right)
GET  /sessions/{s}/terminals           the open terminals (View right)
DELETE /terminals/{t}                  Edit right

GET  /ws                               client WebSocket
```

Client WebSocket messages:

- Client to server: `subscribe {topics}`, `unsubscribe {topics}`, `resync {session_id, epoch, last_seq}`, `ping`, `terminal_input {terminal_id, data}`, `terminal_resize {terminal_id, cols, rows}`.
- Server to client: `session_event {session_id, epoch, seq, event}`, `resync_result {session_id, epoch, status, last_seq}`, `gap {session_id}`, `session_updated {session}`, `workspace_updated {workspace}`, `ui_request {session_id, request}`, `ui_resolved {session_id, request_id}`, `schedule_run {run}`, `session_marks {marks}` (only to the connections of the user that owns the marks), `pong`, `terminal_replay {terminal_id, seq, data}`, `terminal_output {terminal_id, seq, data}`, `terminal_gap {terminal_id}`, `terminal_exited {terminal_id, code, reason}`.
- Topics: `workspace:<id>`, `session:<id>`, `terminal:<id>`.
- For a terminal, `seq` is the byte offset of the first byte of `data`, and `data` is base64 text.

Runner protocol (server to runner WebSocket, JSON):

- Server to runner: `hello {token, protocol}`, `start_session`, `stop_session`, `rpc {session_id, command}`, `ui_response`, `resync {session_id, since_seq}`, `git {op}`, `fs {cwd, op}`, `write_layers {files}`, `sync_config {layers, secrets}`, `set_ssh_keys {keys, unlock_ttl_secs}`, `set_session_ssh_keys {session_id, keys}` (WI-164), `remove_session {session_id}`, `list_provider_models {base_url, api_key?}`, `ping`, `terminal_open`, `terminal_input`, `terminal_resize`, `terminal_close`, `terminal_subscribe`, `terminal_unsubscribe`, `response {rid, result}`.
- `sync_config` carries the full layers and the merged secrets in one message, so that layers and secrets do not get out of step. The server sends it when a runner connects and after each change.
- `sync_dotfiles {files}` (WI-166) carries the full effective set of dotfiles. The server sends it after `sync_config` in each push. A runner that is older answers `unsupported`, and the push still counts as done. The rules are in `docs/design-v11.md`, section 4.1.
- Runner to server: `hello_ack {runner_version, protocol, boot_id}`, `session_event {session_id, epoch, seq, event}`, `session_state`, `ui_request`, `git_result`, `fs_result`, `error`, `pong`, `terminal_replay`, `terminal_output`, `terminal_exited`, `request {rid, body}`.
- `git` has the ops `clone`, `init`, `worktree_add` (the result has `base_commit`), `worktree_restore` (the result has `restored_from`), `worktree_remove`, `status`, `initial_commit` and `checkout` (the result has `commit`). Rejection codes that the server maps to 409: `base_not_commit`, `worktree_path_exists`, `base_missing`, `branch_missing`, `dirty_tree`, `branch_in_use`.
- `fs` has the ops `list`, `read`, `changes` and `diff`. Paths are relative to the session `cwd`. The details are in `docs/design-v2.md` section 8.2.
- A runner request (`request`) has a runner-made `rid` with the prefix `r-`. The server answers with `response {rid, result}` (server to runner). The only body today is `create_delegate`. The server handles each runner request in its own task. The runner waits 30 s, and an open request fails with `disconnected` when the connection ends.
- `start_session` has the flag `delegate` for a delegate session or a side chat (the process has no `delegate` tool). It has `fork_from` for the first start of a side chat (section 9.2.2) and `side_chat_of` for each start of a side chat. `session_started` has `fork_entry_id` for a side chat that the runner forked in this start.
- Each request has an `id`. Each response echoes it.
- `session_started`, `session_state`, `resync`, `resync_result` and `rpc_result` also carry the `epoch`.

## 15. Technology choices

| Area | Choice | Reason |
|---|---|---|
| Language | Rust 2024 edition, stable toolchain (nightly only for the wasm build) | One language for all parts. |
| Async | tokio | Standard. pi-codes uses it. |
| HTTP | axum, tower-http | Standard, WebSocket support. |
| Database | SQLite with sqlx (WAL, migrations) | Embedded, no extra service. |
| OIDC | openidconnect | Works with Authelia. |
| Docker | bollard | Docker Engine API client. |
| Pi RPC | pi-codes (pinned), pi 1.7.0 in the runner image | Typed protocol, strict JSONL framing. |
| Cron | croner | Cron with time zones. |
| UI | GPUI (Zed git revision, pinned) and gpui-kit | Same views on desktop and web. |
| Client storage | SQLite (rusqlite or sqlx), keyring | Local cache, OS keychain. |
| Errors and logs | thiserror, anyhow (binaries only), tracing | Standard. |

## 16. Risks

1. GPUI web maturity and Zed upstream changes. Mitigation: pinned revision, WI-008 spike, Leptos fallback.
2. Pi protocol changes. Mitigation: pinned pi version in the runner image, `AgentBackend` trait, protocol version check at startup.
3. No sandbox in v1. Mitigation: trusted users only. Hardening path in section 8.5.
4. Many users on one session. Mitigation: follow-up queue, sender names, first-response-wins for UI requests.
5. Pi changes how it loads config layers. Mitigation: a live layer test behind `PERRY_PI_BIN` (follow-up of WI-005).

## 17. References

- Pi docs (1.5.2): `docs/rpc.md`, `docs/sdk.md`, `docs/configuration.md`, `docs/settings.md`, `docs/sessions.md`, `docs/containerization.md` at `https://unpkg.com/@earendil-works/pi-coding-agent@1.5.2/`
- pi-codes: https://docs.rs/pi-codes
- GPUI web: `crates/gpui_web` in https://github.com/zed-industries/zed, PR #50228
- gpui-kit: https://github.com/longbridge/gpui-kit
- Prior art: https://github.com/jmfederico/pi-web, https://pkg.go.dev/github.com/khangkontum/pi-web
- Hermes Agent: https://hermes-agent.nousresearch.com/docs
- Sysbox: https://github.com/nestybox/sysbox
