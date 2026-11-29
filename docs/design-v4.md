# Perry: design, iteration 4 (mobile, settings, pi parity, side chats)

Status: draft v4.1 (2026-11-29, after the Codex plan review)

This document is the plan for the fourth iteration. It adds to `docs/design.md`, `docs/design-v2.md` and `docs/design-v3.md`. A work item moves its final decisions into `docs/design.md` when it is done.

Research notes for this plan are in `docs/research/`:

- `web-mobile-dpr.md`: the mobile click bug.
- `settings-and-side-chats.md`: the settings view bugs and the T3 Code side chat design.
- `pi-1.7-parity.md`: the pi 1.7.0 settings keys, RPC commands, extension API and packages, compared with Perry.

A copy of the pi 1.7.0 package (`docs/`, `schemas/`, `dist/`, `examples/`) is in `<scratch dir>`. If that folder is gone, copy the files from the `perry-runner:dev` image (`/usr/local/lib/node_modules/@earendil-works/pi-coding-agent`).

## 1. Goals

- Fix the bugs that the user found in the iteration 3 build (section 2).
- Make side chats work like T3 Code side chats: live context from the main session, a tool to read the main session, and "merge back" (section 5).
- Make the settings view easy to move in: all sections stay, a workspace switcher, new workspaces (section 3).
- Show the pi settings as a form made from the pi JSON Schema (section 4).
- Show the options of third-party pi extensions dynamically (section 6).
- Add the pi features that a pi TUI user has and Perry lacks (section 7).

## 2. Bugs from the user

| # | Bug | Cause | Item |
|---|---|---|---|
| 1 | Clicks do nothing at phone width. | Shown in Chrome device mode (a real phone is not checked yet): `gpui_web` takes the scale from `window.devicePixelRatio`, but the canvas size from `devicePixelContentBoxSize`. In Chrome device mode these do not agree (DPR 3 preset on a 1x screen). GPUI then lays out a window three times too small, and a click lands outside it. A real phone probably agrees on both values. See `docs/research/web-mobile-dpr.md`. | WI-055 |
| 2 | Side chats are only a fork. | WI-047 starts pi with `--fork` and gives no live context, no read tool and no merge back. | WI-063, WI-066, WI-065 |
| 3 | "Manage servers…" removes the instance settings. | It opens the `App` settings target, which has no server and no workspace, so the Instance and workspace groups go. | WI-056 |
| 4 | The workspace settings must stay visible from "Manage servers…", with a workspace switcher as in the sidebar. | The settings target is fixed when the pane opens, and the sidebar is hidden while settings is open. | WI-056 |
| 5 | There is no way to add a workspace. | `POST /workspaces` exists, but client core and the UI have no call. | WI-056 |
| 6 | The "Members", "Projects", "Schedules" and "Secrets" headers repeat the nav label. | Each page has a pane header, a page title and a card title with the same text. | WI-056 |

## 3. Settings navigation and workspaces (WI-056)

- The settings view always shows all groups that apply to the user, in this order:
  1. The workspace group of the current workspace: General, Members, Projects, Schedules, Pi settings (WI-058), Extensions (WI-059), Config files, Secrets.
  2. "Instance · <server>" (admins only): Pi settings, Extensions, Config files (the global layer), and later more.
  3. App: Appearance, Servers.
- A workspace switcher sits at the top of the settings nav. It uses the same tree popover as the sidebar switcher (servers and workspaces only). Move the popover code out of `sidebar/switcher.rs` into a shared widget. A pick keeps the current section when the new workspace has it. The unsaved-text guard applies.
- "Manage servers…" opens App > Servers in the current settings target. It does not change the target. The "Global config" button opens Instance > Config files of that server.
- With no workspace (a new server with no access yet), the workspace group shows one row: "No workspace. Make a workspace."
- New workspace:
  - Client core: `create_workspace`, `update_workspace` (rename) and `archive_workspace` / `delete_workspace` on the existing REST routes. A new workspace must show at once: the store subscribes to the new workspace topic (a new actor command, for example `WatchWorkspace`).
  - UI: "New workspace…" in both switcher popovers (one entry for each server) and on each server row in App > Servers. The dialog asks for a name. The slug comes from the name (a-z, 0-9 and -, 1 to 64 characters) and the user can change it. Admins can also set the owner and the runner image.
  - Workspace > General gets Rename and Archive (owner or admin).
  - The UI fixture answers `POST /workspaces`.
- Headers: remove the page `title(...)` of Members, Projects, Schedules, Secrets, Config files and Servers. The main list uses a card without a title. The pane header keeps "<workspace> · <section>".

## 4. Pi settings form (WI-057 backend, WI-058 UI)

pi 1.7.0 ships `schemas/settings.schema.json` (JSON Schema draft 2020-12, with types, enums, defaults and descriptions). Perry makes the form from this file and does not hard-code the keys.

Backend (WI-057):

- Runner request `pi_schemas {}` → `pi_schemas_result {pi_version, settings, models?}`. The runner reads the files from its installed pi package. The server caches the answer for each runner image.
- REST `GET /workspaces/{ws}/pi/settings-schema` (`View`) → `{pi_version, schema, perry}`. The `perry` part holds Perry annotations for each top-level key:
  - `hidden`: the key has no effect in RPC mode (the TUI keys of section A.5 of the research note) or Perry owns it.
  - `forced`: Perry sets the value (`defaultProjectTrust`).
  - `group`: the section of the form (Model, Interaction, Tools, Sessions and compaction, Network and retries, Shell, Resources, Other).
  - `warning`: a short text, for example "Changes apply to new sessions and after a reload."
  Keep this table in the server (one place for desktop and web).
- REST `GET /workspaces/{ws}/pi/settings` → for each key: the value in the global layer, the value in the workspace layer and the merged value. Disclosure rules:
  - The endpoint needs the right that edits the workspace config files (the same right as `PUT` on a workspace config file), not `View`.
  - Global values show only for keys that the pi schema knows. Other global keys do not show.
  - A value whose key path contains `key`, `token`, `secret`, `password` or `auth` (case does not matter) shows as `"<redacted>"`.
  - The global `mcp.json` never shows to workspace users.
  - `GET /pi/settings` (instance admins) gives the global layer alone, with no redaction.
  - Tests cover a member of another workspace, a viewer and an editor.
- Writes go through the existing config file API: the UI reads `settings.json` of the layer, changes the keys, and writes the full file with `If-Match` (WI-049 revisions). pi `settings.json` is plain JSON. Write it with two-space indents and sorted top-level keys as pi does. Keep the keys that the form does not know.
- `mcp.json`: add it to the layer files. The merge of global and workspace joins `mcpServers` by server name (the workspace wins). The Config files page lists it.
- The server never sends `set_steering_mode`, `set_follow_up_mode`, `set_auto_compaction` or `set_auto_retry`. These RPC commands write `/ws/.agent/settings.json`, which Perry generates. Write a test or a comment that keeps this rule.

UI (WI-058):

- A generic JSON Schema form widget in `ui/perry-ui` (reused by WI-059):
  - `boolean` → switch; `enum` / `anyOf` of `const` → select; `integer` / `number` with `minimum`/`maximum` → number field; `string` → text field; array of strings → list editor; other objects and arrays → a small JSON editor with a parse check.
  - Each row has the key title, the description, the default, a "Reset" action (removes the key from this layer) and a marker for the layer that sets the value now ("from Instance", "from this workspace", "default").
  - A search field filters the rows.
- Pages: "Pi settings" in the workspace group and in the Instance group. Hidden keys do not show. Unknown keys of the layer file show in an "Other keys" section as JSON.
- The page saves with one Save button and shows the conflict message of WI-049 on 412.
- The raw file editor stays in Config files.

Not in this iteration: a form for `models.json` (the raw editor stays), the project layer form (the project layer is the repository `.pi/settings.json`).

## 5. Side chats, version 2 (WI-063 and WI-066 backend, WI-065 UI)

Reference: T3 Code `ContextHandoffService.ts` (see `docs/research/settings-and-side-chats.md`, part 2).

### 5.0 Locks and process facts

- In Perry, the parent and its side chats are always in the same workspace, so they use the same runner. The runner reads the parent transcript from the live parent process (`get_entries`) when it runs, and from the parent session file when it does not.
- Lock order: the parent lock (WI-035) first, then the side chat lock. These operations take the parent lock: side chat start (the fork), merge back, merge cancel, parent prompts while a merge is pending, archive, restore and delete of the parent or a child. No code takes the side chat lock and then the parent lock.
- Tests: a side chat start that races with a parent prompt, two merges that race, a merge that races with a parent prompt, and a merge that races with the archive of the parent.

### 5.1 Start and context

- The start stays as in WI-047 (`pi --fork <parent file> --session-id <id>`). After the fork, the runner reads the fork point from the new forked file (the id of its last entry that came from the parent), not from the parent file, because the parent can change during the fork. The server stores it in `sessions.fork_entry_id`. Check with a real pi 1.7.0 that `--fork` keeps the entry ids. If it does not, record the count of parent entries.
- The Perry pi extension (now `docker/runner/pi/delegate/`; WI-063 renames it to `docker/runner/pi/perry/` and keeps the `delegate` tool) gets a `before_agent_start` hook. For a side chat (env `PERRY_SESSION_KIND=side_chat`, `PERRY_PARENT_SESSION_ID`), the hook asks the runner loopback for the side chat context and returns it as a custom message with `customType: "perry-side-chat-context"`.
- First turn: the full context block:
  - "You are in a side chat beside the main session. The main session may still be running in the same directory. Answer the user's questions. Do not continue or redo the main session's task."
  - "Main session activity since this side chat started:" and one line for each item (user, assistant, tool call, file change), each cut to 240 characters. The whole block is at most 8000 characters. Keep the newest lines and add "- Earlier items cut." when lines go.
  - "Use the read_main_session tool to see the main session's live transcript."
- Later turns: when the parent has new items since the last context, add a short delta block (at most 4000 characters, same line format). With no new items, add nothing.
- The cursor: each context message has `details.through_entry_id`, the last parent entry that it covers. The runner finds the cursor in the side chat's own session file (the newest `perry-side-chat-context` message), so it survives a runner restart with no new storage. With no such message, the cursor is the fork point.
- If the parent has no session file yet at the start, the first block says so and lists the parent's first prompt.

### 5.2 Read tool

- The extension registers `read_main_session {before?, limit?, max_chars_per_item?}` for side chats only. `limit` is at most 100, `max_chars_per_item` at most 20000. The answer lists the items with positions (newest first), the parent status (running or idle) and `next_before` for paging.
- The runner serves it from the parent session: from the live process (`get_entries`) when it runs, else from the parent session file.

### 5.3 Merge back

- `POST /sessions/{side}/merge-back` (`Edit` right; WI-066) takes what the side chat added after the fork point and stores it as pending context on the parent. Rules, under the parent lock:
  - The side chat is idle (its last turn is done).
  - The parent is idle and its pi queue is empty.
  - At most one pending merge for each parent. A merge from the same side chat replaces its old one. A merge from another side chat gets 409.
- The server builds the text at merge time: "Context from side chat "<title>":" and then the user and assistant messages (tool calls as one line each). The cap is 64000 characters; keep the newest and say so when items go.
- Storage: a new table `session_merges (id, parent_session_id, side_chat_id, text, created_by, created_at, delivered_at)`. `Session` gets `pending_merge: Option<PendingMerge {side_chat_id, title, created_at}>`, and the server sends `session_updated` for the parent.
- `DELETE /sessions/{parent}/pending-merge` cancels it.
- Each merge has an id. Delivery: the parent's next `prompt` carries the pending text and the merge id. Steer and follow-up requests get 409 while a merge is pending (the UI tells the user to send a normal prompt). The server gives the text to the runner with the prompt. The runner keeps it for that session, and the Perry extension's `before_agent_start` hook takes it from the runner loopback and returns it as a custom message `perry-merge-back`. The custom message has `details.merge_id`. The server marks the merge delivered when the custom message shows in the event stream.
- Recovery: before the server sends a parent prompt with a pending merge, and after a runner or server restart, it looks for a `perry-merge-back` message with that `merge_id` in the parent transcript. If it finds one, it marks the merge delivered and does not send it again. The runner keeps the pending text for the session until the prompt ends (it does not clear it when the hook reads it), so a hook that runs again in the same turn gets the same text and the extension sends it only once for each `merge_id`.
- If delivery fails (the hook does not run, or the custom message does not show before the turn ends), the prompt still runs, and the merge stays pending. The UI keeps the chip and shows "The context was not sent. It will go with the next prompt."
- If the hook path fails in a test with a real pi, the fallback is inline text before the user text, as T3 Code does.

### 5.4 Other side chat changes

- Titles: a new side chat is "Side chat N" (N counts the parent's side chats). After the first prompt, the title is the first 48 characters of that prompt.
- The Children tab says "idle" for an idle side chat, not "finished".
- The "+" menu puts a separator between the actions and the list of children.
- `/side` in the prompt box starts a side chat (WI-061 adds the command menu; WI-065 adds the entry).

### 5.5 UI (WI-065)

- The side chat tab header has "Merge back". It is off with a reason in a tooltip when a rule fails. "Open in main view" stays.
- The parent prompt box shows a chip "Context from <side chat title>" with an "x" (cancel) while a merge is pending.
- Transcript rows: `perry-side-chat-context` shows as a collapsed row "Context from <parent title>" in the side chat; `perry-merge-back` shows as a collapsed row "Context from side chat <title>" in the parent. A click opens the text.

## 6. Extensions and dynamic options (WI-059)

pi has no options schema for extensions. Perry uses two sources.

Discovery loads the extension code, as each pi start in the workspace does. It runs in the runner with the same `cwd`, agent directory, layers and project trust as a session of that target, with a time limit of 20 s and a memory limit. Errors show on the Extensions page.


- Introspection: the runner runs a small Node script with the pi SDK (`DefaultResourceLoader` with `cwd` and `agentDir`, `reload()`, `getExtensions()`) and returns each extension's path, source package, flags (`name`, `type` boolean or string, `default`, `description`), commands (name, description) and tools (name, description). Runner request `extensions {cwd}` → `extensions_result`. Cache and drop rules as for `models` (60 s, dropped by `sync_config`). If the SDK call does not work, the fallback is the "Extension CLI Flags:" section of `pi --help`. Bundled Perry extensions are marked and have no options.
- A Perry convention in the extension's `package.json`: `"perry": {"settings": {"key": "<settings key>", "schema": "<relative path to a JSON Schema>"}}`. The runner reads the schema file and returns it with the extension. The values live in the layer `settings.json` under that key. The extension reads them with `pi.getSettings()[key]`, so this works in plain pi too.
- Flag values: the layer `settings.json` key `perryExtensionFlags: {"<flag>": true | "<text>"}`. pi ignores the key. At each pi start with flag values, the runner passes only the flags that a loaded extension registers. It uses the discovery cache only when the cache has the current layer generation and `cwd`; else it runs discovery again first. If discovery fails, pi starts with no extension flags and the session shows a warning. An unknown flag makes pi exit with code 1, so this check is required. Changes apply to new sessions.
- WI-059 first checks two facts with the real pi SDK: that discovery works with `DefaultResourceLoader`, and that an unknown settings key survives the settings load and reaches `pi.getSettings()`. If discovery does not work, ship the packages list and the `package.json` settings convention, and move flags to the backlog.
- REST `GET /workspaces/{ws}/extensions?project=<id>` (`View`) and the global form for instance admins.
- UI: an "Extensions" page in the workspace and Instance groups:
  - Packages: the `packages` entries of the layer (`npm:`, `git:`, URL, local path), with Add and Remove, and an "installed" or "not installed yet" state. pi installs a missing package at the next start. Perry never runs `pi install` for a layer.
  - One card for each extension: source, commands, tools, flag controls and the settings form from its schema (the WI-058 form widget).
  - A note: "Changes apply to new sessions."

## 7. Pi feature parity (WI-060 backend, WI-061 UI, WI-062 images, WI-064 fork)

### 7.1 Backend (WI-060)

- Commands: runner request `commands {cwd}` with the isolated short pi process of `models` (`get_commands`), the same cache rules. REST `GET /workspaces/{ws}/commands?project=<id>` → `{items: [{name, description, source: extension | prompt | skill | builtin}]}`. A prompt with a slash command goes through `prompt` as now.
- Compaction: `POST /sessions/{s}/compact {instructions?}`. Forward the `compaction_start` and `compaction_end` events to clients.
- Stats: after each settled turn, the runner sends `get_session_stats` and forwards the answer as a session event `stats {tokens, cost, context_percent?, ...}`. `contextUsage.percent` can be missing or null (for example after a compaction); the UI then shows "unknown". The server keeps the last stats on the session (memory only) and `GET /sessions/{s}/stats` returns them.
- User bash: `POST /sessions/{s}/bash {command, exclude_from_context}` → `bash` RPC; `POST /sessions/{s}/bash/abort`. Forward `bash_execution_update`.
- Queue: the prompt request gets `delivery: prompt | steer | follow_up` (check what exists). `POST /sessions/{s}/queue/clear` → `clear_queue`, returns the texts so the UI can put them back in the prompt box.
- Retry: forward `auto_retry_start` and `auto_retry_end`; `POST /sessions/{s}/retry/abort` → `abort_retry`.
- Export: `POST /sessions/{s}/export` → `export_html` to `/ws/.perry/exports/<session>.html`; `GET /sessions/{s}/export.html` downloads it.
- Reload: `POST /sessions/{s}/reload` restarts the idle pi process of the session (resume of the same file), so it reads new layers, packages and extensions. 409 while it runs.
- Events: also forward `extension_error` and `session_info_changed`. Make sure that the fire-and-forget extension UI requests (`notify`, `setStatus`, `setWidget`, `setTitle`, `set_editor_text`) reach clients as session events.
- Client core: parse the transcript message types `custom` (with `customType`, `display`), `compactionSummary`, `branchSummary` and `bashExecution`; keep the stats, the extension status entries and widgets for each session.

### 7.2 UI (WI-061)

- Command menu: "/" at the start of the prompt box opens a filtered list from the commands endpoint plus Perry actions (`/compact`, `/export`, `/reload`, `/side`, `/stats`). Arrow keys, Enter and Escape work.
- `!cmd` runs the command with context and `!!cmd` without it, through the bash endpoint. The live output shows as a bash row.
- While the agent runs, Enter queues a follow-up (as now) and Alt+Enter steers. The queue row has "Clear" (the texts go back to the prompt box).
- The top bar shows the context use (percent meter) and a popover with tokens and cost.
- Rows: compaction ("Compacting…", then a collapsed summary row), retry status with "Stop retry", custom messages (markdown with the `customType` label; `display: false` hides them), branch summary, extension errors.
- Extension UI: `notify` → a toast; `setStatus` → small chips above the prompt box; `setWidget` → text lines above or below the prompt box; `set_editor_text` → fills the prompt box; `setTitle` is ignored.
- The session menu gets "Export as HTML" and "Copy last answer".

### 7.3 Prompt images (WI-062)

- Add images by paste, by drop and by an attach button (desktop: the GPUI path prompt; web: a file input through a host call). Show them as chips with a preview and an "x". Send them in `images` (the API has the field). Respect `images.blockImages`.
- Show user images in the transcript as small previews.

### 7.4 Fork from a message (WI-064)

- A user message row gets "Fork from here" and "Edit and resend" in its hover row.
- `POST /sessions/{s}/fork {entry_id}` makes a new top-level session in the same project. A worktree session gets a new worktree from the commit of the parent's worktree HEAD (uncommitted changes do not go with it; the UI says so). A chat gets a new chat directory.
- The runner starts pi with `--session <parent file>` and then sends the `fork {entryId}` RPC, which makes a new session file that ends before that message. The same process is the process of the new session. (The first plan, `--fork <parent file> --session-id <id>`, makes a full copy of the parent that nobody uses; pi 1.7.0 checks in WI-064 showed that `--session` leaves the parent file as it is.) It reports the new file, as for a side chat. `fork` returns the message text: "Edit and resend" puts it in the new session's prompt box; "Fork from here" leaves the prompt box empty.
- pi forks only from a user message on the active branch, an extension can cancel a fork (`cancelled: true`), and the answer has no file path. The runner gets the new file from `get_state` after the fork. The UI shows the actions only on user messages of the active branch, and shows a cancel as an error.
- Check the exact `fork` RPC shape and behavior with a real pi 1.7.0 first. If the two steps do not work, use one short isolated pi to make the forked file, then start the session on it.

Not in this iteration: `/tree` navigation and labels (they need a bridge command and a transcript that follows the active branch), `/login` (use `pi auth login` in a terminal tab), `/share`, scoped models.

## 8. Mobile web (WI-055)

- Vendor `gpui_web` from the pinned Zed revision into `ui/vendor/gpui_web` and add a `[patch]` entry in `ui/Cargo.toml`. Keep the changes small and list them in `ui/vendor/gpui_web/PERRY.md`, so that they can go upstream later.
- Fix: in the resize observer, take the logical size from `entry.content_rect()` (CSS px) and the scale from `devicePixelContentBoxSize.inline_size / content_rect.width`. Use this scale everywhere the code used `devicePixelRatio` for the canvas (also the texture clamp branch).
- At phone width, the open right panel must not hide the transcript when the user opens a session: open a session with the panel closed.
- `index.html`: remove `height=device-height` and add `interactive-widget=resizes-content`.
- The top bar status row must fit on one line at 390 px (shorten or hide less important parts).
- Tests: unit tests for the scale math (zero size, a fractional scale such as 2.625, the texture clamp). The user checks taps, scroll and the software keyboard on a real phone after the merge.
- Test: a CDP run at `deviceScaleFactor: 3` where a tap on the visible sidebar button opens the drawer (script in `scripts/` or `ui/web/`, run by hand; document it).

## 8a. LAN mode (WI-067)

The user cannot test on a real phone, because the proxy listens only on loopback and Authelia needs a domain name. WI-067 adds a LAN mode: a LAN host name (default a wildcard DNS name with the LAN IP, for example `perry.192-168-1-20.sslip.io`), the port on the LAN, a certificate for the LAN names from the existing local CA, a CA download for the phone, and docs. The localhost stack and its data stay. See `docs/work/WI-067-lan-mode.md`.

## 9. Work items and waves

| Item | Title | Wave | Depends on |
|---|---|---|---|
| WI-055 | Mobile web: scale fix and phone layout | 15 | — |
| WI-056 | Settings navigation and workspaces | 15 | — |
| WI-057 | Pi settings backend: schema, effective values, mcp.json | 15 | — |
| WI-060 | Pi parity backend: commands, compaction, stats, bash, queue, export, reload, events | 15 | — |
| WI-063 | Side chats v2 backend: locks, fork point, context, read tool, titles | 15 | — |
| WI-067 | LAN mode for phone tests | 15 | — |
| WI-058 | Pi settings form (UI) | 16 | 056, 057 |
| WI-061 | Pi parity UI | 16 | 060 |
| WI-066 | Side chats v2 backend: merge back | 16 | 063 |
| WI-059 | Extensions and dynamic options | 17 | 057, 058, 060 |
| WI-064 | Fork from a message | 17 | 060, 061 |
| WI-065 | Side chats v2 UI | 17 | 061, 066 |
| WI-062 | Prompt images (UI) | 18 | 061, 065 |

Owners of shared code (other items do not change it):

- File boundaries in wave 15: each backend item puts its new code in its own modules (for example runner `daemon/pi_schemas.rs`, `daemon/side_chat.rs`, server `api/pi_settings.rs`, `api/side_chats.rs`). In shared files (the runner protocol enums, the runner dispatch, the server router, the client core store) an item adds only new variants, match arms and routes, and does not reorder or reformat other code. The orchestrator merges in the order WI-060, WI-057, WI-063 and solves the union conflicts.
- The Perry pi extension (`docker/runner/pi/`): WI-063, then WI-066. WI-059 only reads its package to mark it as bundled.
- Runner short-process requests (`models`, `commands`, `extensions`, `pi_schemas`): WI-060 makes the short-process code shared (one helper) and owns it; WI-057 adds `pi_schemas` (no pi process needed; it reads files); WI-059 adds `extensions`.
- Session event types in the protocol: WI-060. WI-063 and WI-066 add only side chat fields of `Session`.
- The prompt box: WI-061. WI-065 (wave 17) and then WI-062 (wave 18) add to it. WI-064 changes only the message hover row and its backend.
- The settings nav and the switcher popover: WI-056. WI-058 and WI-059 add pages to the nav lists only.
- The JSON Schema form widget: WI-058. WI-059 uses it.
- Layer files (`perry-layers`): WI-057 (`mcp.json`). WI-059 adds only the flag key rule.

Rules:

- At most five building children at a time (disk space). The orchestrator deletes the `target/` and `ui/target/` folders of a child worktree after the merge.
- Each branch is merged with `main` before the orchestrator merges it, and `scripts/check-all.sh` passes on the result.
- Migration numbers: `0010` WI-063, `0011` WI-066, `0012` WI-064 (if needed), `0013` WI-060 (if needed).
- Protocol version: the orchestrator raises both versions to 4 once at the end.
- Each UI change is checked by the orchestrator in Chrome on the local stack after the merge (light and dark theme, and a phone width of 390 px at DPR 1 and DPR 3).
- Items that need pi behavior that no test has shown yet (`--fork` entry ids, custom message role, `fork` RPC, SDK introspection) check it first in the `perry-runner:dev` image with an offline pi or with the `strata` model on the local stack, and write the result in the item log.
