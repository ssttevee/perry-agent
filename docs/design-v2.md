# Perry: design, iteration 2 (UI v2, delegates, files, terminal)

Status: draft v2.0 (2026-11-28)

This document is the plan for the second iteration. It adds to `docs/design.md`. When a work item of this iteration is done, it moves the final decisions into `docs/design.md` and keeps this file as the plan record.

The reference for the look and the behavior is T3 Code (https://github.com/pingdotgg/t3code). Section 9 has the facts that we took from its source. Do not copy its code, names or assets. Use it as a reference for layout, behavior and sizes only.

## 1. Goals

- Replace the sidebar views (Tree, Active, Recent, Servers) with a mailbox: one list of the sessions of the current workspace, with the recent sessions on top and collapsible "Working" and "Settled" shelves at the bottom.
- Switch the workspace with a popover. The popover shows a tree of servers and workspaces only.
- Put a search field, a project filter and a "New session" button at the top of the sidebar.
- Make the settings a separate view, not a part of the chat view. Open it from a button at the bottom left of the sidebar.
- Render the transcript and the prompt box in the T3 Code style.
- Add a right panel with tabs: delegate transcripts, a file viewer and a terminal.
- Use libghostty (libghostty-vt) for the terminal, on the desktop and on the web.

## 2. Non-goals for iteration 2

- Pinned and snoozed sessions, drafts list, command palette, drag and drop in the sidebar.
- Search in the message content on the server. The search uses the data that the client has.
- A file editor. The file viewer is read-only.
- Syntax highlighting in the file viewer and in code blocks. (Later. The views must keep a place for it.)
- Delegates of delegates. A delegate session cannot start a delegate (depth 1).
- Terminal splits, a bottom terminal drawer, Kitty graphics and terminal search.
- A browser tab, a PR tab and an issues tab in the right panel.

## 3. Window layout

```
┌──────────────┬──────────────────────────────────┬───────────────────────┐
│ [Workspace ▾]│ Top bar: title · project · branch │ Right panel tabs  [x] │
│ [search][⛃][+]│                        [panel ▣] │                       │
│              │                                  │                       │
│ recent rows  │  transcript (max 736 px, center) │  delegate / files /   │
│ ...          │                                  │  terminal tab content │
│              │                                  │                       │
│ ▸ Working 2  │                                  │                       │
│ ▸ Settled 14 │  prompt box (same column)        │                       │
│ [⚙ Settings] │                                  │                       │
└──────────────┴──────────────────────────────────┴───────────────────────┘
```

- Sidebar: 256 px default. The width does not change in iteration 2.
- Top bar: 52 px. It shows the session title, the project name and the worktree branch. At the right it has the toggle for the right panel.
- Main column: the transcript and the prompt box share one centered column, 736 px maximum.
- Right panel: 540 px default, 360 px minimum, 70 % of the window maximum. A 4 px drag handle on its left edge changes the width. The app keeps the width and the open state in the local settings.
- Below 980 px window width, the right panel shows as a sheet over the main column.
- Below 700 px (the phone layout of WI-017), the sidebar is a drawer (as now), and the right panel is a full-screen sheet with a close button.
- Keys (`mod` is Cmd on macOS, Ctrl on other systems):
  - `mod+alt+b`: show or hide the right panel.
  - `mod+j`: show the terminal tab (make one if none).
  - `mod+n`: new session.
  - `mod+shift+s`: settle or unsettle the open session.
  - `mod+,`: open the settings.
  - `Escape` in the settings: go back.

### 3.1 Theme

- Light and dark themes, and a "System" choice that follows the OS (on the web: `prefers-color-scheme`). The default is "System". The choice is a local setting (desktop: client cache; web: `localStorage`).
- Tokens (section 9.5 has the values): background, sidebar background, card, border, input border, text, muted text, secondary label, accent (hover and active rows), primary, and the status colors ok, warn, error and info.
- Sizes: text 14 px, small text 12 px, extra small 11 px, code 13 px. Radii 4, 6, 8, 12 and 16 px. Button heights 32, 28 and 24 px. Sidebar rows 32 px (slim) and 78 px (card).
- Icons: a small set of SVG icons from Lucide (ISC license), stored in `ui/perry-ui/assets/icons/` and loaded through a GPUI `AssetSource` on the desktop and on the web. Add an icon only when a view uses it. Keep the license file next to the icons.

## 4. Sidebar

### 4.1 Workspace switcher

- The top of the sidebar has one button with the name of the current workspace and its server (for example `Home · nas`). It replaces the old "New session" button.
- A click opens a popover under the button. The popover shows a tree: server rows, and under each server its workspace rows. It shows no projects and no sessions.
  - A server row shows the connection state (dot) and the name. A server that needs a sign-in has a "Sign in" button in the row.
  - A workspace row shows the name and the runner state when it is not `running`.
  - A click on a workspace row makes it the current workspace and closes the popover.
  - At the bottom: "Manage servers…" opens the Servers section of the settings.
- The popover has a filter field when there are more than 8 workspaces.
- The app keeps the current workspace (`server_id`, `workspace_id`) in the local settings. At start, it opens the last workspace. If that workspace is gone, it opens the first workspace of the first connected server.
- With no server, the sidebar shows an "Add server" call to action in place of the list.

### 4.2 Header row

Under the switcher, one row has three controls:

- Search field (flexible width). It filters the sessions of the current workspace by title, project name and worktree branch. The match ignores case. Results replace the list and include settled sessions. Arrow keys move the highlight, and Enter opens the session. Escape clears the field.
- Project filter (icon button, 28 px). A popover with its own search field, an "All projects" row and one row for each project of the workspace. A click selects one project. Shift+click toggles more projects. The button shows the first letter of the project, two stacked letters for two or more projects, or a folder icon for "All projects". The filter is a local setting for each workspace.
- New session (icon button, 28 px). It opens a draft session in the main column (section 6.3). If the project filter has exactly one project, the draft uses it.

### 4.3 Mailbox

The list shows the top-level sessions of the current workspace that are not archived. Delegate sessions (section 7) do not show in the list. A session is in one of these groups:

| Group | Rule | Sort |
|---|---|---|
| Active (no header, at the top) | Not working and not settled. | Newest first by the "return time": the latest of `created_at`, the time the user unsettled it, and `last_activity_at`. |
| Working (shelf) | `status` is `running`, or it stopped running less than 2 s ago. A session in `waiting_ui` is not "working": it goes to Active, because it needs the user. | Newest first by the last prompt time. |
| Settled (shelf) | The user settled it and there was no activity after that, or the auto-settle rule applies (no activity for 7 days). | Newest first by the settle time (or the last activity for auto-settled sessions). Show 10 rows; "Show N more" adds 25. |

- The shelves stay at the bottom of the sidebar (the list area pushes them down). Each shelf has a 32 px header with a chevron, the label and a muted count. The shelves are collapsed by default. The app keeps the collapsed state in the local settings. A collapsed shelf still shows the row of the open session.
- Card row (Active and Working), 78 px, radius 6:
  - Line 1: project initial badge, project name (small, secondary color), and at the right the status: "Working 12s" (info), "Needs input" (warn, for `waiting_ui`), "Failed" (error), "Done" (ok, when the session finished after the user last saw it), else the relative time.
  - Line 2: the title (14 px, medium weight, one line).
  - Line 3 (small, muted): the branch of the worktree (if any), the number of delegates (if any), the trigger icon for scheduled sessions, and the model at the right.
  - On hover: the status is replaced by a "Settle" button.
- Slim row (Settled), 36 px: the project initial (dim), the title and the relative time. On hover the time is replaced by an "Unsettle" button.
- A click on a row opens the session in the main column and marks it seen.
- After "Settle" of the open session, the app opens the next row of the Active group (or nothing).

### 4.4 Settle and seen state (server)

Settle and seen are per user. A family member who settles a session does not change the list of another member.

- Table `session_marks(user_id, session_id, settled_at NULL, seen_at NULL)`, primary key `(user_id, session_id)`.
- A session is settled for a user when `settled_at` is set and `settled_at >= last_activity_at`. So new activity unsettles a session without a write. The client applies the 7-day auto-settle rule; the server does not store it.
- "Done" (unread) shows when `last_activity_at > seen_at` (or `seen_at` is empty) and the session is not running.
- API:
  - `GET /workspaces/{ws}/session-marks` → `{items: [{session_id, settled_at, seen_at}]}` for the caller.
  - `PUT /sessions/{s}/marks {settled?: bool, seen?: bool}` → the new marks. `settled: true` sets `settled_at = now`; `false` clears it. `seen: true` sets `seen_at = now`. The `View` right is enough.
- Client WebSocket: `session_marks {session_id, settled_at, seen_at}` goes only to the connections of the same user.
- The client cache stores the marks with the sessions.

## 5. Settings view

- The settings are a full window view. The sidebar is replaced by the settings navigation. "Back" (top left, and `Escape`) returns to the last session.
- The "Settings" button is at the bottom left of the sidebar (gear icon and label).
- Navigation (left, 240 px, sidebar background), with groups:
  - App: General (theme), Servers (add, rename, remove, sign in, sign out; this replaces the old Servers tab).
  - Workspace (the current workspace; the group header shows its name): General (name, runner state, recreate for admins), Members, Projects, Schedules, Config files, Secrets.
  - Instance (admins only): Global config.
- Content: a 48 px header with the page name, then a scroll area with a centered column (896 px maximum).
- Section: a 16 px semibold title over a card (radius 12, border, card background). Rows in the card have a 1 px divider.
- Row: 16 px by 12 px padding, two columns: at the left the label (14 px, medium) and a description (12 px, muted), at the right the control. Below 512 px the row has one column.
- Lists (members, projects, schedules, files, secrets) are cards with one row per item and a button row on top.
- Editors (config files, schedule forms) keep the current logic in `model/settings.rs`. Only the layout changes.
- The unsaved-text guard of the current settings pane stays (a move away asks first).

## 6. Session view

### 6.1 Transcript

- One centered column, 736 px maximum, with 16 px side padding.
- User message: right-aligned bubble, 80 % maximum width, radius 16, `message` background, 12 px padding. Long text is clipped at 176 px height with "Show full message". On hover a row under it shows the sender name, the time and a copy button.
- Assistant text: no bubble, markdown, 14 px with a relaxed line height. On hover a row shows copy and the time.
- Work log: a turn is the run from a user message to the end of the agent run.
  - In a finished turn, all tool calls and thinking fold into one row "Worked for 2m 10s ›" (muted, bottom border). The final assistant text stays visible under it.
  - Inside a turn, the tool calls between two assistant texts form one summary row, for example "Read 3 files, changed 2 files, ran 4 commands". The words come from the pi tool names: `read` → read file, `edit`/`write` → changed file, `bash` → ran command, `grep`/`find`/`ls` → searched, `delegate` → delegated, other → used tool.
  - While the turn runs, the summary row shows the latest tool.
  - A summary row expands to one row per tool call: 24 px minimum height, a 16 px muted icon, a one-line label (the command, or the path) and a chevron. A tool row expands to the arguments and the output (monospace, 320 px maximum height with scroll). An `edit` row shows the diff of the edit (from the tool details) with colored lines.
  - A `delegate` row shows the delegate title, its status dot and "Open" (section 7.4).
- Thinking: a row "Thinking" with an icon. Expanded: a bordered box with muted italic text.
- Code blocks in markdown: radius 8, border, secondary background, a header with the language (11 px monospace) and a copy button.
- Working indicator: "Working for 12s" with a live timer at the end of the transcript while the session runs.
- Errors and extension UI requests keep their current function, with the new look.

### 6.2 Prompt box

- A card (radius 16, border) in the main column, under the transcript. The text field grows to 208 px, then scrolls.
- Footer of the card, left to right: the model picker (with the thinking level inside it), the behavior choice when the agent runs (steer or follow-up), and at the right a round 32 px send button with an arrow. While the agent runs and the field is empty, the button is a round stop button (error color, square icon).
- Enter sends. Shift+Enter adds a new line.
- Queued follow-up prompts show as small cards above the prompt box until pi takes them.

### 6.3 Draft session

- "New session" opens a draft in the main column: an empty transcript and the prompt box. The prompt box footer has more controls at the left: the project picker, the mode (`Local` = checkout, `Worktree`) and, for a worktree, the base branch.
- The session is made when the user sends the first prompt: the client calls `POST /projects/{p}/sessions` with the prompt. The `base_not_commit` repair of WI-028 shows in the draft (message and "Make first commit" button).
- The old New session dialog is removed.

## 7. Delegates

A delegate is a child session that a session starts to do a part of its task. Pi 1.7.0 has no built-in delegate. Perry adds one through a pi extension. Each delegate is a normal Perry session, so it has a transcript, a status and a session file, and the UI can show it live.

### 7.1 Data

- `sessions.parent_session_id NULL` and a new trigger value `delegate`. `Session` in the protocol gets `parent_session_id: Option<SessionId>`.
- A delegate session has the project and the `cwd` of its parent, and no worktree of its own (`worktree_id` is empty). Thus the archive of a delegate never removes the worktree of the parent.
- `created_by` is the `created_by` of the parent.
- The archive of a parent archives its delegates.

### 7.2 Flow

1. The runner starts each pi process with `--extension /opt/perry/pi/delegate/index.ts`, and these env values: `PERRY_SESSION_ID`, `PERRY_DELEGATE_URL` (a loopback HTTP address of the runner, for example `http://127.0.0.1:7071`), `PERRY_DELEGATE_TOKEN` (a random token for each pi process) and `PERRY_DELEGATE_DEPTH` (`0` for a normal session, `1` for a delegate).
2. The extension registers the tool `delegate` with the parameters `task` (text, required), `title` (short text, optional) and `model` (optional). When `PERRY_DELEGATE_DEPTH` is not `0`, it does not register the tool.
3. `execute` sends `POST /delegates` to the runner with the token, the parent session id and the parameters.
4. The runner sends the runner protocol request `create_delegate {id, parent_session_id, task, title, model}` to the server.
5. The server checks the parent (it exists, it is not archived, it is not a delegate). It makes the session row and starts it on the runner as a normal session with the prompt `task`. It answers `delegate_created {id, session_id}` (or an error). It sends `session_updated` to the clients.
6. The runner answers the extension with the session id. The extension calls `onUpdate` with `details: {session_id, status: "running"}`. The UI uses `details.session_id` to link the tool call to the delegate session.
7. The extension waits with `GET /delegates/{session_id}/result` (long poll, it repeats after a timeout). The runner answers when the delegate run ends (`agent_end`, then the session is idle): `{status: "done"|"failed"|"aborted", text, usage}`. `text` is the last assistant text, cut at 50 KB.
8. `execute` returns `content: [{type: "text", text}]` and `details: {session_id, status, usage}`. A failed delegate gives `isError: true`.
9. Abort: when the tool `signal` fires, the extension sends `POST /delegates/{session_id}/abort`. The runner aborts the delegate pi run.

- The runner listens for the delegate HTTP API on loopback only. It checks the token of each pi process and that the parent session id belongs to that token.
- A user can send prompts to a delegate session (it is a normal session), but the delegate result goes to the parent only from the first run.
- Pi can run more than one `delegate` call of one turn at the same time. The runner allows 4 open delegates for each parent; more calls wait.

### 7.3 API

- `GET /workspaces/{ws}/sessions` does not return delegates unless `parent=<id>` or `include_delegates=true`.
- `GET /sessions/{s}/delegates` → the delegate sessions of a parent.
- `session_updated` events carry `parent_session_id`, so the client can keep the list of delegates up to date.

### 7.4 UI

- The parent transcript shows each `delegate` tool call as a row with the title, the status dot and "Open".
- "Open" opens the delegate in a right panel tab (`delegate:<session_id>`). The tab shows the full live transcript of the delegate, without the prompt box. A bar at the bottom shows the model, the status and "Open in main view".
- The Delegates list (the "+" menu of the right panel, section 8.1) lists all delegates of the open session.

## 8. Right panel

### 8.1 Tab bar

- The tab bar is 40 px. Tabs are 24 px high, 144 px maximum width, radius 6, small text. The active tab has the accent background. The tab icon changes to a close "x" on hover.
- A "+" button opens a menu: "Files", "Terminal", and the delegates of the open session.
- The tabs belong to the open session. A switch to another session shows the tabs of that session (the app keeps the tab list of each session in memory, not on disk).
- Tab kinds: `files` (one), `file:<path>` (one for each open file), `delegate:<session_id>`, `terminal:<terminal_id>`.

### 8.2 Files

- The Files tab has a toggle at the top: "Changes" and "All files".
  - Changes: the files that `git status` reports in the session `cwd`, with `+N −M` for each file. A click opens the diff of the file in a `file:` tab.
  - All files: a lazy tree of the session `cwd`. A filter field filters the names of the loaded tree. A click on a file opens it in a `file:` tab.
- A `file:` tab shows the file read-only with line numbers in a monospace font. For a changed file, a toggle switches between "Diff" (unified diff, colored lines) and "File".
- Large files: the server sends at most 1 MiB. The tab shows "File too large" above that. A binary file shows "Binary file".
- Refresh: the Changes list loads again when the session ends a tool call `edit`, `write` or `bash`, and when the user presses refresh.
- API (all with the `View` right, paths relative to the session `cwd`):
  - `GET /sessions/{s}/files?path=<dir>` → `{items: [{name, kind: file|dir|symlink, size}]}`.
  - `GET /sessions/{s}/files/content?path=<file>` → `{path, size, binary, too_large, text}`.
  - `GET /sessions/{s}/changes` → `{items: [{path, status, additions, deletions}]}`.
  - `GET /sessions/{s}/changes/diff?path=<file>` → `{path, diff}` (unified diff against `HEAD`; an untracked file gets a diff from empty).
- Runner protocol: `fs {op}` with the ops `list`, `read`, `changes` and `diff`, and the answer `fs_result`. The runner rejects paths that leave the `cwd` (`..`, absolute paths, symlinks that point out of `/ws`).

### 8.3 Terminal

- A terminal is a shell in the runner container, in the `cwd` of a session. A session can have more than one terminal. All members with the `Edit` right can type in a terminal; members with `View` can watch.
- Runner: it starts the shell (`$SHELL` or `/bin/bash -l`) on a PTY. It keeps the last 512 KiB of output for each terminal for a replay. The terminal stays open when no client watches. The runner ends it on `terminal_close`, when the shell exits, when the session is archived, and after 24 h without a watcher.
- Size: the last client that sends a size wins.
- REST:
  - `POST /sessions/{s}/terminals {cols, rows}` → `Terminal {id, session_id, title, created_by, created_at, exited}` (`Edit` right).
  - `GET /sessions/{s}/terminals` → the open terminals.
  - `DELETE /terminals/{t}` (`Edit` right).
- Client WebSocket:
  - Topic `terminal:<id>`. On `subscribe`, the server first sends `terminal_replay {terminal_id, data, seq}` with the kept output, then live `terminal_output {terminal_id, seq, data}`.
  - `terminal_input {terminal_id, data}` and `terminal_resize {terminal_id, cols, rows}` from the client (`Edit` right).
  - `terminal_exited {terminal_id, code}`.
  - `data` is base64 text in the JSON messages.
- Runner protocol: `terminal_open`, `terminal_input`, `terminal_resize`, `terminal_close`, `terminal_subscribe {since_seq}`, and from the runner `terminal_output`, `terminal_exited`, `terminal_replay`.
- Client: a crate `ui/terminal` (`perry-terminal`) wraps libghostty-vt (section 8.4) and a GPUI view that draws the grid. The view:
  - feeds output bytes, and resets and feeds the replay on a new subscribe;
  - draws the cells (text runs for each row, foreground and background colors, bold, italic, underline, inverse, wide characters) and the cursor;
  - encodes keys with the libghostty key encoder (it reads the terminal modes) and sends paste with bracketed paste when the mode is on;
  - scrolls the scrollback with the mouse wheel and the trackpad;
  - sends the size in cells when the view size changes;
  - supports copy of a mouse selection (libghostty selection).
- The terminal font is a monospace font. The web build bundles it.

### 8.4 libghostty

- Library: libghostty-vt 1.0 (MIT). Rust binding: `libghostty-vt` from https://github.com/uzaaft/libghostty-rs at a pinned git revision, because the `wasm32-unknown-unknown` support is not yet in a crates.io release.
- Build: Zig 0.17 must be on `PATH` (or set `ZIG`). The binding builds libghostty-vt from a pinned Ghostty source. Set `GHOSTTY_SOURCE_DIR` for offline builds.
- Web: the Zig static library links into the same Rust wasm file (one linear memory). The web build registers a secure random source (Web Crypto). The `docker/server` web stage installs Zig 0.17.
- Risks: duplicate compiler-rt symbols, Zig and Rust wasm feature mismatch, and performance under heavy output on the web. WI-040 is a spike with a gate. If the wasm link fails, the fallback is the official `ghostty-vt.wasm` module, loaded by JavaScript and called through `wasm-bindgen`, behind the same Rust trait.

## 9. T3 Code reference (facts from its source, commit 45099f95)

These facts come from `apps/web/src/` of T3 Code. Use them for sizes and behavior.

### 9.1 Sidebar

- Order: header row (search `h-8`, project filter icon button `size-7`, new-thread button `size-7`), then the inbox rows, then the shelves Working, Snoozed and Settled with `mt-auto` (at the bottom).
- Inbox sort: newest first by the latest of created, unsettled, last run requested, last run completed, and stopped working. Working: newest first by the last user send; a thread stays "working" for 2 s after it stops; a thread that needs input goes back to the inbox. Settled: by settle time; 10 rows, then "Show N more" adds 25.
- Shelf header: a collapsible 32 px row with the label and a muted count. Collapsed by default, kept in local storage.
- Card row: 78 px, radius 6. Line 1: project icon 16 px, project name 12 px, status at the right (Working with time, Waiting, Approval, Input, Failed, Done, else relative time). Line 2: title 14 px medium. Line 3 (12 px): environment, terminal state, PR, `+N −M`, provider icon. Hover: Snooze and Settle replace the status.
- Slim row: 36 px; icon (40 % opacity, gray until hover), title, relative time; hover: Undo.
- Settle: hover button, `mod+shift+s`, or drag; then it opens the next thread. Unsettle: Undo, drag out, pin, or any new activity. Auto-settle: after 7 days without activity.
- Footer: icon buttons, the first is Settings (gear).

### 9.2 Settings

- A left nav (240 px, sidebar background, search on top), and a content area with a 48 px header and a scroll column (`max-w-4xl`).
- Section: 16 px semibold title over a card (`rounded-xl`, border, card background), rows with top dividers.
- Row: `px-4 py-3`, grid `[1fr auto]` with a 32 px gap. Left: title 14 px medium and description 12 px muted. Right: the control (selects 160 px minimum). One column below 512 px.

### 9.3 Transcript

- Column `max-w-[46rem]` (736 px), shared with the composer.
- User: right bubble, `max-w-[80%]`, `rounded-2xl`, 12 px padding, clipped at 176 px with "Show full message".
- Assistant: no bubble, markdown 14 px, relaxed line height.
- Work log: a finished turn folds to "Worked for 2m 10s ›"; tool groups as "Read 3 files, Changed 2 files, Ran 4 commands"; row 24 px with a 16 px icon and a chevron; output 320 px maximum.
- Thinking: a "Thinking" row; expanded as a bordered muted italic box.
- Code block: `rounded-lg`, border, secondary background, header with the language (11 px mono) and copy.
- Working: "Working for 12s" with a live timer.
- Composer: a `rounded-2xl` card, editor up to 208 px; footer: model picker (with effort), and a round 32 px send button; stop is round and red with a square.

### 9.4 Right panel

- Width 540 px default, 360 px minimum, 70 % maximum; a 4 px handle at the left edge; an overlay sheet below 980 px.
- Tabs 24 px, 144 px maximum, `rounded-md`, 12 px text; active tab `bg-accent`; the icon becomes an "x" on hover; a "+" menu.
- Subagent tab: the full child timeline with a read-only bar (model, status, "Open parent") in place of the composer. The parent groups subagents as "N subagents" with status dots.
- Terminal: a canvas renderer over libghostty-vt compiled to wasm.

### 9.5 Theme tokens

| Token | Light | Dark |
|---|---|---|
| Background | `#fcfcfc` | `#000000` |
| Sidebar | `#fafafa` | `#000000` |
| Card | `#ffffff` | `#0f0f0f` |
| Border | `#e4e4e7` | white 8 % |
| Input border | `#d4d4d8` | white 11 % |
| Text | `#18181b` | `#fafafa` |
| Muted text | `#71717a` | `#a3a3a3` |
| Secondary label | `#52525b` | `#8f8f8f` |
| Accent (hover) | `#f4f4f5` | white 4 % |
| Row hover / active / selected (dark) | | text color at 8 % / 11 % / 7 % |
| Primary | `oklch(0.488 0.217 264)` (about `#3b4fd9`) | `oklch(0.571 0.21 264)` (about `#5468f0`) |
| Status | ok emerald, warn amber, info sky, error red | same hues, lighter |

Fonts: system sans (`-apple-system`, Inter on the web) and a system monospace (SF Mono; a bundled monospace font on the web).

## 10. Work items

| Item | Title | Wave | Depends on |
|---|---|---|---|
| WI-030 | Session marks (settle and seen) | 8 | — |
| WI-031 | UI shell v2: theme, icons, layout, right panel frame | 8 | — |
| WI-035 | Delegates: extension, runner, server | 8 | — |
| WI-037 | Files API: runner and server | 8 | — |
| WI-039 | Terminal backend: runner PTY and relay | 8 | — |
| WI-040 | libghostty terminal view (spike and gate) | 8 | — |
| WI-032 | Sidebar mailbox and workspace switcher | 9 | 030, 031 |
| WI-033 | Settings view | 9 | 031 |
| WI-034 | Transcript, prompt box and draft session | 9 | 031 |
| WI-038 | Files tab | 9 | 031, 037 |
| WI-041 | Terminal tab | 9 | 031, 039, 040 |
| WI-036 | Delegates tab and transcript rows | 10 | 034, 035 |

Rules for the parallel items:

- Wave 8 backend items (030, 035, 037, 039) all add to `perry-protocol`, the server router and `perry-client-core`. Add new code in new modules where possible (for example `api/marks.rs`, `api/files.rs`, `api/terminals.rs`) and keep the edits of shared files small, so that the merges stay simple.
- Do not change the protocol version constants. The orchestrator changes them once after each wave.
- Each backend item adds its calls to the UI fixture server (`ui/fixture`), so that the UI items of wave 9 can test without a real server.
- WI-031 makes the module layout for the UI items of wave 9 (separate files for the sidebar, the settings view, the session view and each right panel tab), so that these items do not edit the same file.
