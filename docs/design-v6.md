# Perry design, iteration 6: remote runners

Status: plan (2026-11-30). This file adds to `docs/design.md` and `docs/design-v5.md`. It comes from the discussion in the thread "Extensible Runner Environments and Credentials".

## 1. Goal

One workspace can build and test on more than one operating system from one conversation. Examples:

- An agent edits code in the workspace and runs `cargo test` on the Mac and on a Linux machine in parallel.
- An agent runs `xcodebuild` on a Mac, which no container can do.
- Heavy commands move off the Perry host, so parallel sessions do not starve each other.

## 2. Decisions from the discussion

1. **The harness stays at home.** pi (and later Claude Code or Codex) runs only on the workspace runner (the Docker container of the workspace, called the *home runner* here). Model keys, OAuth logins, harness state, memories and session files stay there. Nothing about them syncs.
2. **Other machines only run commands.** A machine that joins Perry is an *executor*. The UI calls executors "Runners". An executor needs only the `perry-executor` binary and git. It needs no Node, no pi and no model key.
3. **The executor connects out.** The executor opens a WebSocket to the server. The server needs no SSH key and no route into the machine. The executor can use the public URL, or a private listener on a LAN or Tailscale address.
4. **Git moves the code.** Before a remote command, the home runner makes a *snapshot commit* of the worktree (with uncommitted and untracked files) and sends it as a git bundle. The executor keeps one checkout for each session, so build output (`target/`, `node_modules/`) stays warm between commands.
5. **Ignored files stay home by default.** A `.env` or other ignored file goes to the executor only when a setting or the call forces it. Forced files do not go into a commit. They go on a side channel and the executor writes them with mode `0600`.
6. **Changes can come back.** With `sync_back`, the executor commits its changes (also new files that git does not ignore) as a child of the snapshot. The home runner merges that commit into the worktree with a three-way merge. Conflicts go back to the agent in the tool result.
7. **No SSH backend, no sync of harness state, no LLM proxy.** These are not needed in this model.
8. **Security is light for now.** The users are one family. Still, an executor proves its identity with a key pair, because an agent in a workspace container can reach the private listener.

## 3. Words

| Word | Meaning |
|---|---|
| Home runner | The existing workspace runner (`perry-runner` in Docker). It runs pi and holds the worktrees. |
| Executor | A machine that runs commands for sessions. Program: `perry-executor`. UI name: "Runner". |
| Snapshot | A commit object of a worktree state, made with a temporary index. It does not change the branch or the index. |
| Checkout | The directory on an executor for one session: `<executor root>/checkouts/<workspace id>/<session id>/`. |
| Target | The executor that a command runs on. A call gives a name or a label selector. |

## 4. Executors

### 4.1 Registry (server)

Executors belong to the instance. Instance admins manage them in Settings > Instance > Runners.

Each executor record has:

- `id`, `name` (unique, editable)
- `public_key` (ed25519)
- `labels`: the reported ones (`os`, `arch`, `docker`, `hostname`) and user labels (free `key=value` pairs)
- `workspaces`: `all`, or a list of workspace ids that can use it
- `created_at`, `last_seen_at`, `last_address`, `version`, `status` (`online` or `offline`, live)
- `revoked_at`

### 4.2 Enrollment

1. An admin clicks "Add runner" and gives a name. The server makes a one-time enrollment token (valid 1 hour) and shows the commands for macOS, Linux and Windows.
2. On the machine: `perry-executor enroll <server url> --token <token> [--name <name>]`. The executor makes an ed25519 key pair, keeps the private key in its config directory (mode `0600`), and sends the public key with the token. The server stores the public key and marks the token used.
3. `perry-executor run` connects and stays connected. It connects again after a loss, with backoff.

Config directory: `$PERRY_EXECUTOR_HOME`, else `~/.config/perry-executor` (Linux and macOS) or `%APPDATA%\perry-executor` (Windows). It holds `config.toml` (server URL, executor id, root directory) and `key`.

### 4.3 Connection

- Path: `GET /executor/connect` on the public listener (WebSocket upgrade). In the stack, the proxy must let this path past Authelia, because the executor cannot do a browser sign-in. The server checks the executor's signature itself.
- A private listener: the setting `executor.listen` (for example `0.0.0.0:7443`) opens a second plain listener that serves only `/executor/connect`. Use it on a LAN or a Tailscale address. TLS on this listener is optional (Tailscale encrypts already).
- Handshake: the server sends `challenge {nonce}`. The executor sends `hello {executor_id, signature(nonce), protocol, version, capabilities}`. The server checks the signature with the stored public key and answers `hello_ack` or closes the socket.
- Capabilities: `os` (`linux`, `macos`, `windows`), `arch`, `hostname`, `shell` (the default shell), `git_version`, `docker` (true if `docker` is on `PATH`), `mise` (true if `mise` is on `PATH`).
- Ping every 20 seconds. The server marks the executor offline after 60 seconds without a message.

### 4.4 What an executor does

- **Sync:** apply a bundle to the checkout of a session, then check out the snapshot commit. The checkout keeps ignored files (build output) and removes tracked files that the snapshot removed (as `git checkout --force` plus a clean of untracked files that are not ignored).
- **Forced files:** write the files that the request carries (path relative to the checkout, mode `0600`).
- **Exec:** run a command in the checkout with the user's login shell (`$SHELL -lc` on Unix, `cmd /C` or the configured shell on Windows), with a timeout, streamed stdout and stderr, and cancel (kill the process group).
- **Sync back:** after the command, if the request asks, commit the changes (also new files that git does not ignore) as a child of the snapshot and return the commit as a bundle.
- **Terminals:** open a PTY in the checkout (`portable-pty`, ConPTY on Windows), with the existing terminal messages.
- **Clean-up:** remove the checkout of a session when the server asks (the session is archived or deleted), and on `perry-executor prune`.

`perry-executor` is a new crate, `crates/perry-executor`, separate from `perry-runner`, so that it stays small and builds on Windows. It uses `perry-protocol` and plain `git` commands.

## 5. Remote commands

### 5.1 The tools

The home runner gives the agent two tools. The tool logic is in the home runner (loopback API, like `delegate`). In this iteration only pi gets the tools, through the Perry pi extension. An MCP front end for other harnesses comes later.

- `list_runners()`: the executors that this workspace can use, with name, labels and status.
- `run_on(target, command, timeout_s?, sync_back?, include?, exclude?)`:
  - `target`: an executor name, or a label selector such as `os=macos` or `os=linux,arch=arm64`. A selector picks the first online match (sorted by name).
  - `command`: a shell command line.
  - `timeout_s`: default 600, maximum 7200.
  - `sync_back`: default `false`.
  - `include`, `exclude`: gitignore-style patterns for this call (see 5.3).
  - Result: target name, exit code, duration, the output (stdout and stderr together in order, the last 50,000 characters when it is longer, with a note), and for `sync_back` the list of files that came back and any conflicts.
- Calls to different targets can run at the same time. pi runs tool calls of one turn in parallel when the model asks for more than one.
- A pi abort cancels the remote command.

### 5.2 Flow

1. pi calls `run_on`. The extension calls the home runner's loopback API.
2. The home runner makes a snapshot of the session `cwd`: `GIT_INDEX_FILE=<temp>`, `git add -A` (respects `.gitignore`), `git write-tree`, `git commit-tree` with the `HEAD` commit as parent (no parent in a repository with no commits). It keeps the commit with a ref `refs/perry/snapshots/<session id>/<n>`, so that git does not collect it. It keeps the last 20 refs for each session.
3. The home runner makes a bundle: `git bundle create - <snapshot> --not <last snapshot that this executor acknowledged for this session>`. With no known base, the bundle has the whole history up to the snapshot. (A shallow first bundle is a later optimization.)
4. The home runner sends a `RunnerRequest::ExecStart` to the server with the target, the bundle (base64, in chunks), the forced files, the command and the options.
5. The server checks that the workspace can use the executor and that it is online. It sends the request to the executor and relays the output to the home runner (`ExecOutput`, then `ExecExit`).
6. The executor applies the bundle, writes the forced files, runs the command and streams the output. With `sync_back`, it sends a result bundle.
7. The home runner records the acknowledged snapshot for (session, executor). With a result bundle it fetches the commit and merges it into the worktree: `git merge-tree --write-tree <snapshot> <worktree snapshot now> <result>`, then it writes only the changed paths into the worktree. A conflict leaves the worktree file as it is and goes into the result.

### 5.3 Which files go

The rules, from the highest priority:

1. The `include` and `exclude` of the call.
2. The file `.perry/sync.toml` in the repository: `include = [...]`, `exclude = [...]`.
3. The default: tracked files plus untracked files that git does not ignore.

`include` adds ignored files (they go as forced files, not into the snapshot). `exclude` removes any file, tracked or not, from what the executor gets. A forced file set larger than 10 MiB fails with a clear error. A Perry project setting for `include` (for client repositories) is a later item.

### 5.4 Size limits

- Bundle chunks: 512 KiB of data in each message. The protocol does not limit the bundle size. The home runner refuses a first bundle larger than 1 GiB.
- Output: the executor sends all output. The tool result keeps the last 50,000 characters. The full output of the last call stays in the executor checkout under `.perry-exec/last.log`.

## 6. Protocol

The types are in `crates/perry-protocol` (WI-087). The module docs of `perry_protocol::executor` and `perry_protocol::runner` hold the full flows. This section is the summary.

### 6.1 Executor protocol (`perry_protocol::executor`)

JSON text frames with a `type` field, like the runner protocol. `EXECUTOR_PROTOCOL_VERSION` starts at 1. Each server request has an `id` (`RequestId`) that the executor echoes. Binary data is base64. A chunk holds at most `CHUNK_SIZE` (512 KiB) decoded bytes.

Server to executor (`ServerToExecutor`):

- `challenge {nonce}`, `hello_ack {executor_id, name}`
- `exec_start {id, workspace_id, session_id, bundle_chunks, snapshot, forced_files: [{path, data_base64}], command?, timeout_s, sync_back}`. A missing `command` is a *sync only*: the executor applies the snapshot and runs nothing.
- `bundle_chunk {id, index, data}`, `exec_cancel {id}`, `checkout_remove {id, workspace_id, session_id}`, `ping {id}`
- Terminals: `terminal_open {id, terminal_id, workspace_id, session_id, cols, rows, title?, created_by?, created_at?}` (no `cwd`: the executor uses the checkout), and `terminal_list`, `terminal_input`, `terminal_resize`, `terminal_close`, `terminal_subscribe`, `terminal_unsubscribe` as in the runner protocol.

Executor to server (`ExecutorToServer`):

- `hello {executor_id, signature, protocol, version, capabilities}`. The signature covers `signing_payload(nonce, executor_id)`: a fixed domain prefix, the nonce and the id, each with a length prefix.
- `exec_output {id, seq, data}`: `seq` is the byte offset in one combined stdout and stderr stream.
- `exec_exit {id, code?, duration_ms, snapshot_applied, result_bundle_chunks?, result_commit?, error?}`: exactly one for each exec. `snapshot_applied` is the acknowledgement of the snapshot (also when the command fails). A timeout has `error: "timeout"`, a cancel has `error: "cancelled"`.
- `result_chunk {id, index, data}` after `exec_exit`.
- `pong`, `ack`, `error`, and the terminal answers `terminal_replay`, `terminal_list_result`, `terminal_output`, `terminal_exited`.

An executor runs the execs of one checkout one at a time. An exec is complete after `exec_exit` and all result chunks. A lost executor connection fails the incomplete execs and ends all terminals of the executor at once (`TerminalExitReason::ExecutorLost`): a terminal does not survive a reconnect. An executor writes forced files without it following symbolic links.

### 6.2 Runner protocol additions (protocol 6)

- `RunnerRequest::ListExecutors {session_id}`, answered by `RunnerResponse::Executors {executors}`.
- `RunnerRequest::ResolveExecutor {session_id, target}`, answered by `RunnerResponse::Executor {executor}`. The bundle base depends on the executor, so the runner resolves the target first, then builds the bundle and pins `exec_start` to `id:<executor id>`.
- `RunnerRequest::ExecStart {session_id, exec_id, target, snapshot, base?, bundle_chunks, forced_files, command?, timeout_s, sync_back}`. The runner chooses `exec_id`. The server answers `RunnerResponse::ExecAccepted {executor}` or `Error` with the code `no_match`, `offline`, `forbidden` or `invalid_input`. `target` is `id:<executor id>`, a label selector (has `=`) or a name.
- `RunnerToServer::ExecBundleChunk {exec_id, index, data}` follows the request. `RunnerToServer::ExecCancel {exec_id}`.
- Server to runner: `ExecOutput {exec_id, seq, data}`, `ExecExit {exec_id, code?, duration_ms, snapshot_applied, result_commit?, result_chunks?, error?}`, `ExecResultChunk {exec_id, index, data}`, and `ExecFailed {exec_id, code, message}` (codes `executor_lost`, `bundle_incomplete`, `cancelled`, `internal`). `ExecFailed` replaces the `ExecStarted` of the first plan: the response `ExecAccepted` says that the exec started.
- `ServerToRunner::ExecutorSync {id, session_id, executor_id}`: for a terminal on an executor. The home runner makes a snapshot, sends a sync-only `ExecStart` with `target: "id:<executor id>"`, waits for `ExecExit` with `snapshot_applied`, and answers `ack` (or `error`). Then the server sends `terminal_open` to the executor.
- `PROTOCOL_VERSION` and `RUNNER_PROTOCOL_VERSION` are 6.

### 6.3 REST and client events

- `GET /api/v1/executors` (instance admin): `List<ExecutorInfo>`.
- `POST /api/v1/executors/enrollments {name}` (instance admin): `Enrollment {token, expires_at, commands: {macos, linux, windows}}`.
- `POST /api/v1/executors/enroll {token, public_key, name?, capabilities}` (no session; the token is the credential): `{executor_id, name}`.
- `PATCH /api/v1/executors/{id} {name?, labels?, workspaces?}` (`UpdateExecutorRequest`): `labels` replaces the user labels and cannot use the reported keys; `workspaces: null` means all. `DELETE /api/v1/executors/{id}` revokes (the server closes the socket).
- `GET /api/v1/workspaces/{ws}/executors` (members): the executors that the workspace can use. A member does not see `last_address`, `user_labels`, `workspaces` and `revoked_at`.
- `POST /api/v1/workspaces/{ws}/sessions/{id}/terminals` gets an optional `executor` (`ExecutorId`). The `Terminal` of the answer has `executor_id` and `executor_name`.
- Client WebSocket event `executor_status {id, status, last_seen_at}` to instance admins and to members of workspaces that can use the executor. A change of name, labels or access does not send an event: the client loads the list again.

## 7. UI

- **Settings > Instance > Runners** (instance admins only):
  - A list: a status dot, the name, `os/arch`, the labels as chips, the version, "last seen" and the address.
  - "Add runner": a dialog with a name input. Then it shows the token, the expiry and three command blocks (macOS, Linux, Windows) with copy buttons. The dialog shows "Waiting for the runner" and changes to "Connected" when the runner connects.
  - A row opens an edit form: the name, the user labels (key and value inputs with "+"), the workspaces (All, or a list with check boxes), and "Revoke" (with a confirm).
- **Session view:** a `run_on` tool row shows the target name and its OS icon, the command, a status (running, the exit code), the duration and the output (folded when long). `list_runners` uses the normal tool row.
- **Right panel "+" menu:** "Terminal on <runner>" for each online executor that the workspace can use. The tab title has the runner name.

## 8. Tests

- **Unit and integration tests (CI-safe):** the server registry and enrollment, signature checks, the relay with a fake executor, the executor with a local bare repository and a fake server, snapshots, bundles and the merge on the home runner.
- **Live check on this Mac (orchestrator):**
  - A native macOS executor: `cargo build -p perry-executor --release`, enroll against the local stack, run as a background process (a launchd plist is optional).
  - A Linux executor in a Docker container: `docker/executor/Dockerfile` (Debian slim, git, build tools, `perry-executor`), a compose profile `executors` with the service `executor-linux` that enrolls from an environment variable token and keeps its key in a volume.
  - A session in the Hello project runs `run_on` on `os=macos` and `os=linux` (`uname -a`, a build, a file that comes back with `sync_back`, a forced `.env`), and a terminal on each runner.
- **Windows:** the user installs a Windows executor by hand later. `perry-executor` must compile for Windows (check with `cargo check --target x86_64-pc-windows-msvc` when the target is installed), and `docs/executors.md` must describe the Windows install.

## 9. Later (not in this iteration)

- An MCP front end for `run_on`, for Claude Code and Codex. A `perry-sh` shell wrapper with a default target for each session.
- A default target for each session ("a macOS session"), and delegates with a default target.
- A git mirror on the server, logical paths, restore of an archived session on another runner.
- A signed runner bundle with self-update, an install script (`curl ... | sh`), service files.
- Labels on secrets, an `env` for each executor, a Perry project setting for forced files.
- Live sync for long processes (dev servers).
- Load and cache warmth in the target choice.
- mise and direnv in the base image and on executors (`mise exec` when a checkout has a `mise.toml`).
- The Docker `runtime` option (Kata) and an Incus backend for isolation.
- Authelia step-up for presence-required secrets.

## 10. Work items

| Item | Title | Wave | Depends on |
|---|---|---|---|
| WI-086 | Sidebar: search obeys "Show settled" | 23 | — |
| WI-087 | Protocol for executors and remote commands | 23 | — |
| WI-088 | Server: executor registry, enrollment, connection and relay | 24 | 087 |
| WI-089 | `perry-executor`: enroll, connect, sync, exec, terminals | 24 | 087 |
| WI-090 | Home runner: snapshots, `run_on`, `list_runners`, sync back | 24 | 087 |
| WI-091 | UI: Runners settings, `run_on` rows, executor terminals | 24 | 087 |
| WI-092 | Stack, Linux executor image, docs and live checks | 25 | 088, 089, 090, 091 |

Owners in wave 24: WI-088 owns `crates/perry-server`. WI-089 owns `crates/perry-executor` and `docker/executor/`. WI-090 owns `crates/perry-runner` and the Perry pi extension (`docker/runner/pi/perry/`). WI-091 owns `ui/` and the UI fixture. WI-087 also adds an empty `crates/perry-executor` crate to the root `Cargo.toml`, so that WI-089 does not change that file. Only WI-087 changes `crates/perry-protocol`; a wave 24 item that needs a protocol change writes it in its log, makes the smallest change, and tells the orchestrator.

## 11. Round 4: user feedback (2026-11-30)

The user tested iteration 6 on the desktop, on a Windows executor and on a Pixel phone. The back gesture works, and a long press no longer turns the screen blue. These are the new requests.

### 11.1 Settings (WI-095)

- **Escape:** in Settings, Escape closes the open form or dialog first (for example "Add runner" or "Edit runner"). Escape closes the Settings page only when no form or dialog is open.
- **Delete a revoked runner:** a revoked runner row has a "Delete" button with a confirm. It removes the runner record forever. A runner that is not revoked has no Delete button; the server refuses to delete it (409). Old terminals and `run_on` rows that point to the runner keep working: they show the stored name.

### 11.2 Terminal tabs (WI-096)

- **Close kills the shell:** a close of a terminal tab ends the shell (`DELETE /terminals/{id}`), on the home runner and on executors. There are no background terminals.
- **Exit closes the tab:** when the shell exits (for example after Ctrl-D), its tab closes on every client that shows it.
- **"+" menu:** Files, then the terminal group ("Terminal", then "Terminal on <runner>" for each online runner), then Side chat. The menu does not list terminals that have no tab.
- Terminals that run without a tab (made before this change) end when the runner is recreated or the session is archived. No migration is necessary.

### 11.3 Shared panel tabs (WI-097, after WI-096)

- The tab list of the right panel for each session (the tabs and their order) is stored on the server for the session. It is the same for all users and all clients that can see the session. The user decided this on 2026-11-30, so that a helper sees the same tabs as the person they help.
- The active tab, the panel width and the "panel is open" flag stay local to each client, so that a tab does not change under a user while they read it.
- The server keeps one row for each session, with a revision. A client sends the full list with the revision that it knows. On a conflict the server answers 409 with the current list, and the client applies its change to that list again.
- A WebSocket event `panel_tabs {session_id, tabs, rev}` goes to all clients that can see the session.
- A tab that points to a thing that is gone (a closed terminal, a removed file, an archived side chat) is removed from the list.

### 11.4 Phone terminal (WI-098)

The user found these problems on the Pixel (Chrome on Android) with a home runner terminal:

- The prompt (`root@295033ad90e8:/ws/worktrees/hello/s-4734dca3# `) fills the width of the terminal exactly. Typed text then shows on wrong lines: `pwd` shows as `...#`, then `p`, then `wd`. The terminal size that the client sends and the size that it draws are most likely different.
- In this state, a close of the panel or a switch of tabs, and then a return to the terminal, adds an extra prompt line.
- When the Android keyboard hides (the keyboard button, or the back gesture), the terminal does not know that it lost focus. A tap on the terminal then does not open the keyboard again.

### 11.5 Touch press feedback (WI-099)

On touch screens, a press on a row (sidebar sessions and folders, menu items, list rows in Settings, the panel "+" menu) shows the same highlight as a mouse hover, from the touch start to the touch end or the start of a scroll. A long press keeps the highlight until the context menu opens.

### 11.6 Work items

| Item | Title | Wave | Depends on |
|---|---|---|---|
| WI-095 | Settings: Escape closes forms; delete revoked runners | 27 | — |
| WI-096 | Terminal tabs: close kills, exit closes, "+" menu groups | 27 | — |
| WI-097 | Panel tabs shared by all users of a session | 28 | 096 |
| WI-098 | Phone terminal: width, extra prompt, keyboard focus | 27 | — |
| WI-099 | Touch press feedback | 27 | — |

Owners in wave 27: WI-095 owns `ui/perry-ui/src/views/settings/` and the executor parts of `crates/perry-server`. WI-096 owns `ui/perry-ui/src/views/panel/` (but not `panel/terminal/` input and size code) and `ui/perry-ui/src/model/panel.rs`. WI-098 owns the terminal view (`ui/perry-ui/src/views/panel/terminal.rs`, `panel/terminal/`) and the web host. WI-099 owns the sidebar and menu row styles. When an item must change a file that another item owns, it makes the smallest change and writes it in its log.


## 12. Round 5: shared terminal size (2026-11-30)

The user tested round 4 on the Pixel, and all phone checks pass. Then the user opened the same terminal on the desktop. The desktop showed broken lines, for example `lsot@295033ad90e8:...#` (the typed `ls` on top of `root`).

### 12.1 Cause

- The runner keeps the raw output bytes of a terminal and sends them as the replay. Bash wrote these bytes for the phone width (47 columns). At that width the prompt fills the line, so bash sends `space CR` for the forced wrap.
- The desktop fed the replay into a grid at its own width (more than 100 columns). There `space CR` goes back to the start of the same line, so `ls` writes on top of `ro`.
- After that the desktop sent its own size. The last size wins (design-v2 section 8.3), so the phone then got output for the desktop width. Two clients with different sizes always break one of them.

The output stream is correct only at the size of the PTY when the shell wrote it. So all clients must show the terminal at the size of the PTY, and a replay must apply the size changes at the same points as the live stream.

### 12.2 Behavior (WI-100)

- **One size for each terminal:** the PTY size is the smallest columns and the smallest rows of all clients that show the terminal now. A client shows a terminal when it has the `Edit` right, it is subscribed, the terminal tab is the active tab, the panel is open, and the page is visible. This is like the tmux `smallest` window size. The person with the phone and the helper on the desktop then both see all of the screen.
- A client that hides the tab, closes the panel, hides the page, unsubscribes or disconnects stops counting. The server then calculates the size again and resizes the PTY. When no client counts, the PTY keeps its last size.
- A client with only the `View` right does not count. It shows the grid at the PTY size.
- **The grid follows the PTY:** the client model (libghostty) always has the PTY size, not the size of the view. When the view is larger, the grid shows at the top left and the free area stays empty, with a thin line at the edge of the grid. When the view is smaller (a viewer, or for a short time), the client clips the grid and keeps the cursor row visible.
- **Sizes in the stream:** the runner and the executor record each PTY resize at its output offset. The replay starts with the size at the start of the replay, and it has the resizes inside the replay with their offsets. A live resize goes to the watchers in the same ordered stream as the output. The client resets its model, sets the start size, feeds the bytes, and applies each resize at its offset. Then the client shows the same screen as a client that watched from the start.
- **Old executors:** an executor that sends no sizes still works. The server uses the size that it knows, as today.
- The start size of a new terminal (WI-098) does not change: the first client is the only client.

### 12.3 Work items

| Item | Title | Wave | Depends on |
|---|---|---|---|
| WI-100 | Shared terminal size and sizes in the replay | 29 | — |

WI-100 changes `crates/perry-protocol` (terminal messages), `crates/perry-runner` (terminals), `crates/perry-executor` (terminals), `crates/perry-server` (terminal relay and the size policy) and the terminal view in `ui/`. No other item runs in wave 29.
