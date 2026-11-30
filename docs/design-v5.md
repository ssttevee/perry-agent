# Perry: design, iteration 5 (phone fixes, thread details, thread links, sidebar tree)

Status: draft v5.0 (2026-11-29)

This document is the plan for the fifth iteration. It adds to `docs/design.md` and to `docs/design-v2.md` through `docs/design-v4.md`. A work item moves its final decisions into `docs/design.md` when it is done.

The user tested the iteration 4 build on a Pixel 9a (Android, Chrome) and in a desktop browser. This plan comes from that feedback.

References:

- T3 Code source: `~/.t3/worktrees/t3code/t3-81118d65`. Useful files (under `apps/web/src/components/`): `chat/ThreadDetailsCard*`, `chat/ThreadDetailsItemsMenu.tsx`, `chat/ThreadRelationshipsControl.tsx`, `chat/PanelLayoutControls.tsx`, `BranchToolbar.tsx`, `chat/ChatComposer.tsx`, `chat/ComposerAttachmentStrip.tsx`.
- pi 1.7.0 package: `<scratch dir>`, or the `perry-runner:dev` image (`/usr/local/lib/node_modules/@earendil-works/pi-coding-agent`).

## 1. Goals

- Fix the phone problems that the user found (section 2).
- Show the JSON values of the pi settings form as inputs (section 3).
- Move the session header into a "thread details" popover, as in T3 Code (section 4).
- Make the sidebar easier to use, and add a tree view (section 5).
- Make an archive final. Archived threads stay readable but do not continue (section 6).
- Add thread links: a user can link other threads to a prompt, and pi reads them with one general tool. Merge back becomes a link (section 7).
- Make the prompt box popovers float, and let users attach any file (section 8).
- Smaller transcript changes and a find bar (section 9).
- A markdown preview for files (section 9a).
- Right-click menus and clearable search fields (section 10).

## 2. Phone problems (Pixel 9a, Chrome)

| # | Problem | Item |
|---|---|---|
| 1 | The software keyboard covers the prompt box. The content does not move up. | WI-068 |
| 2 | Tabs cannot be closed. | WI-068 |
| 3 | A drag on the sidebar drawer also scrolls the transcript. | WI-068 |
| 4 | The title bar text for the worktree and the git status overlaps. | WI-073 (the text moves into the thread details popover) |
| 5 | Backspace does not work in the terminal. | WI-069 |
| 6 | The terminal keyboard does not open again after it closes, until the user changes or opens tabs again. | WI-069 |
| 7 | The terminal has no extra keys (arrows, Ctrl, Alt, Esc, Tab, F-keys and more). | WI-069 |

Notes for the cause (the items must confirm them):

- Keyboard: with `interactive-widget=resizes-content`, Chrome on Android makes the layout viewport smaller. Find out if the canvas size follows `visualViewport` or a fixed CSS height. The fix must keep the focused text input (prompt box, terminal) above the keyboard. Use `visualViewport` resize events if the layout viewport does not change.
- Tabs: the close button shows only on hover. A phone has no hover. Show the close button on the active tab on touch devices (or at narrow width), and add a long press menu (section 10).
- Drag: the drawer drag and the transcript scroll both get the touch move. When a horizontal drawer drag starts, the scroll view must not get the move events (and the reverse).
- Terminal backspace: Android keyboards send `keyCode 229` and `beforeinput` with `inputType = deleteContentBackward`. The WI-054 text input path must map it to DEL (`0x7f`), and also handle `deleteWordBackward` and `insertLineBreak`.
- Terminal keyboard: a tap on the terminal must open the keyboard again also when the hidden input still has the focus (for example blur, then focus, in the same user gesture).

### 2.1 Terminal extra keys (WI-069)

- A key bar above the keyboard, as in Termux. It shows when the terminal has the focus on a touch device, and at narrow width. A toggle in the terminal tab menu shows it on the desktop too.
- Row 1: Esc, Tab, Ctrl, Alt, Shift, ↑, ↓, ←, →, Home, End, PgUp, PgDn.
- Row 2 (it opens from an "Fn" key): F1 to F12, Ins, Del, `|`, `~`, `/`, `-`.
- Ctrl, Alt and Shift are sticky: one tap sets them for the next key (typed or tapped). A double tap locks them. The key shows the state.
- The keys send the same bytes as the desktop key path (the terminal crate input encoder), so the app cursor mode and the modifiers work.
- A tap on the bar must not close the software keyboard or move the focus away from the terminal.

## 3. Pi settings form: JSON values as inputs (WI-070)

- The schema form widget (WI-058) shows some keys as a JSON text area. Show them as inputs:
  - An object with `properties`: a group of rows, one for each property, with the same row layout. Nested objects are indented groups.
  - An array: one row for each item, with the input of the item schema and an "x" (remove). A "+" button at the end adds an empty item. Up and down buttons change the order for arrays of objects.
  - A map (`additionalProperties` with a schema): key and value rows, with "+" and "x".
  - `enum` and `const`: a select. `oneOf` and `anyOf` of simple types: a type select and then the input.
- Keep "Edit as JSON" as a toggle on each complex value. Use the JSON text area only for a schema that the form cannot show (write the reason in a tooltip).
- Extension options (WI-059) use the same widget, so they get the same inputs.

## 4. Thread details popover (WI-073)

- Remove the bar under the thread title (status, Rename, Archive, More). Remove the title bar "Side chat" button. Remove the "Copy last answer" action.
- Add a "Thread details" button in the title bar (an info icon), as "Toggle thread details" in T3 Code. A click opens a popover under it. A second click, Escape or a click outside closes it.
- The popover shows, from top to bottom:
  - The title (a click on Rename edits it in place), the status (idle, running, waiting, error) and the model.
  - The project name, the worktree path and branch, the base branch, and the git status (ahead, behind, changed files). The title bar shows none of this text now. This removes the overlap on phones (section 2, item 4).
  - The parent thread (for a delegate or a side chat) with a link that opens it.
  - Children: the delegates and side chats of the thread, each with a status dot, the title and the age. A click opens the child in a panel tab. This replaces the panel "Children" tab, which goes. The list scrolls when it is longer than the popover (the popover has a max height that fits the window).
  - Linked threads (section 7).
  - Actions: Rename, Fork, Export, Compact, Reload and the other actions of the old "More" menu, then Archive and Delete (with a confirm). Show only the actions that the user's role permits (a viewer sees none of the write actions). This also fixes the WI-064 follow-up: the viewer saw Rename and Archive.
- New side chats start only from the panel "+" menu (and `/side`).
- On a phone, the popover is a sheet that fills the width.

## 5. Sidebar (WI-074)

### 5.1 Fixes

- The "Unsettle" button shows partly under the settled thread row. Fix the layout, so that the button is fully inside its row.
- Put the "Settle" button at the top right of the thread row, at the same place as the age or "Done" text. It replaces that text on hover (and is always visible on touch, at the same place).
- A switch to another workspace clears the selected thread. The main view shows the empty state of the new workspace.
- A new workspace with no running runner shows the projects of the previous workspace. The project list must come from the selected workspace only, and must be empty while it loads.
- The sidebar project filter gets a "Manage projects…" entry at the end. It opens Settings > Workspace > Projects of the current workspace.

### 5.2 Tree view

- A second sidebar view: a tree of projects → threads → children → their children, and so on (delegates and side chats). The model is the Claude Code desktop thread list: compact rows, indent lines, a chevron to expand and collapse.
- Each thread row has a colored dot for its activity state:
  - Running: an accent color that pulses (or a spinner where pulses are not possible).
  - Waiting for the user (a UI request, a question): amber.
  - Error: red.
  - Unread (new output that the user has not seen): a filled accent dot.
  - Idle and read: a dim hollow dot.
  - Settled: no dot, dim text.
- A toggle in the sidebar header changes between the mailbox view and the tree view. The app keeps the choice (local settings).
- The search, the project filter and the settle actions work in both views. In the tree, a search shows the matching threads with their ancestors.
- Archived threads are not in the tree. The existing archived list stays.

### 5.3 Thread right-click menu

- Rename, Filter (sets the sidebar project filter to the project of the thread), Settle or Unsettle, Archive, Delete (with a confirm).
- It uses the context menu widget (section 10). A long press opens it on a phone.

## 6. Archive is final (WI-071)

- An archive cannot be undone. `PATCH /sessions/{s}` with `archived: false` gets `409 archived_final`. Remove the restore code (`unarchive`) and the "Restore" action in the UI.
- Archived threads stay readable: the transcript, the files of the session (pi session file) and the links to them. A user can still read an archived thread in the main view (read only: no prompt box). The `read_thread` tool (section 7) can read them.
- The archive of a thread archives all its children (delegates and side chats, at all depths). Check that the cascade handles children of children, and that forks are not children (a fork is a new thread and stays).
- Worktrees: the archive removes the worktree of a thread only when no other thread that is not archived uses it. Count the sessions with the same `worktree_id`, and the children that run in the parent's directory. Add a test for two threads on one worktree.
- The pi session files of archived threads stay on the runner volume. Check that `remove_session` in the runner does not delete them.
- Delete (`DELETE /sessions/{s}`) stays. It removes the thread for all users. A delete of a parent deletes its children too (check the current code).

## 7. Thread links and one read tool (WI-072 backend, WI-075 and WI-076 UI)

### 7.1 Links

- A prompt can carry links to other threads of the same workspace: `links: [session_id]` in the prompt request (and in the create session request for the first prompt).
- The server checks that each target exists, is in the same workspace and that the user can view it. Archived targets are permitted.
- Storage: `session_links (session_id, target_session_id, created_by, created_at, prompt_id)`, with a unique pair. A link stays after the prompt.
- Delivery to pi: the runner keeps the links of the next prompt, and the Perry pi extension's `before_agent_start` hook returns a custom message `perry-thread-links` with `details.links = [{id, title, kind, status}]`. The text says: "The user linked these threads. Use the read_thread tool to read them." and lists the titles and ids. Use the same delivery and recovery rules as the WI-066 merge text (a delivery id; the server marks it delivered when the custom message shows in the event stream).
- `Session` gets `links: Vec<SessionLink {id, title, kind, archived}>` (or a separate `GET /sessions/{s}/links`; the item decides). The client store keeps them.

### 7.2 One read tool

- Replace `read_main_session` with `read_thread {thread?, before?, limit?, max_chars_per_item?}`:
  - With no `thread`, it lists the threads that this session can read: its parent chain, its children, its linked threads and the parents of linked side chats. Each has an id, the title, the kind, the status and the relation.
  - With `thread` (an id, or `"parent"`), it reads that thread, with the same paging and limits as `read_main_session`.
- The runner checks that the session can read the target. The server sends the readable set to the runner (or the runner asks the server). The item decides; the check must not trust the model.
- The tool is registered for all Perry sessions, not only side chats. Keep `read_main_session` as an alias for side chats for one iteration, so that old transcripts still work.
- Delegates: if the `delegate` tool has its own read of a child result, make it use the same code.

### 7.3 Merge back is a link

- "Merge back" in a side chat tab now adds a link to the side chat to the parent's prompt box (a link chip, section 8) and focuses the parent's prompt box. The user can add text and send. Nothing goes to the server until the prompt.
- Remove the pending merge state: the `merge-back` and `pending-merge` routes, `Session.pending_merge`, the hook path for `perry-merge-back` and the UI chip. Keep the `session_merges` table (no destructive migration). Old `perry-merge-back` messages still show in the transcript.
- The side chat context block (WI-063) says "Use the read_thread tool with thread=\"parent\"".

## 8. Prompt box (WI-075)

- The project selector and the model selector open as popovers that float above the prompt box. They do not push the content up. A click outside, Escape, or a loss of focus closes them.
- The project selector gets "Manage projects…" at the end. It opens Settings > Workspace > Projects.
- Base branch input (new session with a worktree): while the user types, a popover above the prompt box shows the matching branch names (from `GET /projects/{p}/branches?q=`, WI-071). A click or Enter fills the input. Arrow keys move in the list.
- Thread links: a new "Link thread" button (a link icon) next to the attach button. It opens a popover like the model selector, with a search field and the threads of the workspace (title, project, status dot, age; archived threads at the end, dim). A pick adds a link chip to the prompt box. The chip has an "x". The prompt sends `links`.
- Attachments: the "Attach images" button becomes "Attach files" and takes any file.
  - Images go as now (WI-062). If the model has no image input (`input` of the model list), show a note on the chip: "This model cannot see images. The file goes as a file." and send it as a file.
  - Other files upload to `POST /workspaces/{ws}/attachments` (WI-071) and show as file chips (icon, name, size). The prompt sends their ids.
  - Paste and drop take any file. A dropped file keeps its real name (WI-062 follow-up: it was "pasted-N").
  - The new session draft also gets the attach and link buttons (WI-062 follow-up).
- A viewer does not see the prompt box (WI-064 follow-up). Show a short read-only note.

## 9. Transcript (WI-076)

- Add space (about 6 px) between the user message bubble and the copy and fork buttons under it.
- "Fork from here" uses a git fork icon. "Edit and resend" uses a pencil icon.
- Find bar: Ctrl-F (Cmd-F on macOS) in a thread view opens a find bar at the top of the transcript. It highlights all matches, scrolls to the current match and shows "3 of 12". Enter and Shift-Enter go to the next and previous match. Escape closes it. On the web the app takes Ctrl-F before the browser. The search covers the text of user and assistant messages and of expanded tool rows.
- Link rows: a `perry-thread-links` custom message shows as a row of link chips. A click opens the thread (the main view for a top-level thread, a panel tab for a child).
- File attachments show as file chips in the user message.

## 9a. Markdown preview for files (WI-077)

- The file tab shows a rendered preview of a markdown file (`.md`, `.markdown`, `.mdx`), with a "Preview" and "Source" toggle. Preview is the default.
- The renderer covers CommonMark and the GitHub extensions (tables, task lists, strikethrough, autolinks). It uses a parser crate, not the small transcript subset.
- Relative links open other files of the session in new file tabs. Anchor links scroll to the heading. Relative images load through the session files API.
- The transcript keeps its renderer in this iteration. A later item can move it to the new renderer.

## 10. Shared widgets (WI-068 and WI-070)

- Context menu (WI-068): `widgets/context_menu.rs`. Right-click on the desktop and web, long press (about 500 ms with no move) on touch. Items with an icon, a label, an optional key hint, a separator and an off state. It closes on a pick, Escape or a click outside. It stays in the window bounds.
- Tab menu (WI-068): Close, Close others, Close to the right, Close all. The panel tabs and the main tabs (if any) use it.
- Clearable search (WI-070): each search field (sidebar search, settings search, model selector, thread link selector, branch list and others) shows an "x" at the right when it has text. A click clears the text and keeps the focus.

## 11. Follow-ups from iteration 4 in this plan

- The viewer sees the prompt box, Rename and Archive: WI-073 and WI-075.
- A side chat tab goes after a reload: WI-068 keeps the open panel tabs for each thread (local settings).
- A dropped image is named "pasted-N": WI-075.
- No note for models without image input: WI-075.
- The new session draft has no attach button: WI-075.

## 12. Work items and waves

| Item | Title | Wave | Depends on |
|---|---|---|---|
| WI-068 | Phone shell: keyboard, drawer drag, tabs, context menu | 19 | — |
| WI-069 | Terminal on phones: backspace, focus, extra keys | 19 | — |
| WI-070 | Schema form inputs and clearable search | 19 | — |
| WI-071 | Backend: final archive, branch list, file attachments | 19 | — |
| WI-072 | Backend: thread links, read_thread, merge back as a link | 19 | — |
| WI-073 | Thread details popover | 20 | 068, 071 |
| WI-074 | Sidebar: fixes, tree view, thread menu | 20 | 068, 071 |
| WI-075 | Prompt box: popovers, links, files, branches | 20 | 070, 071, 072 |
| WI-076 | Transcript: spacing, icons, find bar, link rows | 20 | 071, 072 |
| WI-077 | Markdown preview for files | 20 | — |

Owners of shared code:

- `widgets/context_menu.rs` and the panel tab strip: WI-068. WI-074 uses the widget.
- `widgets/input.rs` (clear button) and `widgets/schema_form.rs`: WI-070.
- Terminal input path (`views/panel/terminal*`, the web host text input code, `ui/terminal`): WI-069. WI-068 changes only the web host viewport and touch code. Both add new functions and do not reorder other code.
- Server: WI-071 owns `api/sessions.rs` (archive), the new `api/attachments.rs` and the branch route. WI-072 owns the new `api/links.rs`, `api/merge_back.rs` and the pi extension (`docker/runner/pi/perry/`). In the shared files (the router, the protocol enums, the client core store and HTTP, the fixture) each item adds only new routes, variants and arms. The orchestrator merges WI-071 first, then WI-072.
- Session view: WI-073 owns the header and `session/mod.rs` layout. WI-076 puts the find bar in its own module and adds only one mount point in `session/mod.rs`. WI-075 owns `session/prompt_box.rs`, `session/attachments.rs`, `views/draft.rs` and `views/model_picker.rs`.
- Sidebar (`views/sidebar/`): WI-074.
- File tab (`views/panel/file.rs`), `model/markdown.rs` and the new `widgets/markdown.rs`: WI-077.

Rules:

- At most five building children at a time (disk space). The orchestrator deletes the `target/` and `ui/target/` folders of a child worktree after the merge.
- Migration numbers: `0013` WI-071 (if needed), `0014` WI-072.
- Protocol version: the orchestrator raises both versions to 5 once at the end.
- Each UI change is checked by the orchestrator in Chrome on the local stack after the merge (light and dark theme, desktop width, and a phone width of 390 px at DPR 3 with touch emulation). The user checks the phone items on the Pixel 9a after the iteration.

## 13. Second round of user changes (WI-078 to WI-080)

The user checked the iteration 5 build and asked for these changes (2026-11-30).

### 13.1 Sidebar (WI-078)

- Move the tree view toggle to the bottom of the sidebar, at the right, on the same line as the Settings button.
- In the tree view, the project filter button becomes an "Expand all / Collapse all" toggle. The mailbox view keeps the filter button.
- The sidebar width can change with a drag of its right edge, as the right panel does. Keep a minimum and a maximum width, and keep the width in local settings. A double click on the edge goes back to the default width.
- Multi-select: the thread right-click menu gets "Select". It starts a select mode: each row shows a check box, a click toggles a row, and Shift-click selects a range. A bar at the bottom of the sidebar shows "N selected" and the actions Settle, Unsettle, Archive and Delete (with one confirm for all) and Cancel. Escape ends the mode. A long press on a phone also opens the menu with "Select".
- Fix the tree project count: it counts only top-level threads (WI-074 follow-up).

### 13.2 Right panel and title bars (WI-079)

- Remove the list of children from the panel "+" menu. The menu has only the actions (Files, Terminal, Side chat).
- A panel with no tabs shows the same actions as large buttons in the middle of the panel, in place of "Press + to open Files or a terminal."
- The chat title bar and the panel tab bar have the same height, so their bottom borders are on one line.
- While the right panel is open, hide the title bar button that opens the panel. The panel "x" closes it.
- The tab right-click menu items (Close, Close others, Close to the right, Close all) have no icon.
- The thread details popover has no "Project" section heading. The rows stay (WI-073 follow-up).
- Settings form: "+ Add item" and "+ Add entry" move the focus to the new input (WI-070 follow-up).

### 13.3 New session view and message actions (WI-080)

- The new session view shows the project selector and the Local / Worktree selector with the base branch input in the middle of the view (above or in place of the empty-state text), not in the prompt box.
- The prompt box of the new session view has the same controls as the prompt box of a session (attach, link, model, send), in the same order and size.
- The message actions "Fork from here" and "Edit and resend" show only the icon, with the text in a tooltip.
- Find bar: bind Ctrl-F as well as Cmd-F on macOS, and a click in the transcript gives the pane the focus, so the find key works after it (WI-076 follow-up).
- A file drop must not type the file name into the prompt text (WI-075 follow-up).
- A new session can start with files and no text (WI-075 follow-up). The server create request needs a prompt: send a short default text, or let the server take an empty prompt with attachments. The item decides.

### 13.3a File view word wrap (WI-081)

- The file tab's Source view and Diff view wrap long lines at the panel width. A wrapped line keeps one line number (on its first row), and in the diff the line colors cover all its rows.
- A "Wrap" toggle in the file tab header turns wrap off, for code where the user wants one row for each line. The app keeps the choice (local settings). Wrap is on by default.
- Selection, copy and the line numbers stay correct with wrap. Copy gives the original lines (no added line breaks).
- Long files must stay fast: the rows have different heights now, so the list must measure them without a layout of the whole file in each frame.

### 13.4 Work items

| Item | Title | Wave | Depends on |
|---|---|---|---|
| WI-078 | Sidebar: toggle place, expand all, resize, multi-select | 21 | — |
| WI-079 | Right panel and title bars | 21 | — |
| WI-080 | New session view and message actions | 21 | — |
| WI-081 | File view word wrap | 21 | — |

Owners: WI-078 owns `views/sidebar/` and the sidebar width code in `views/shell.rs`. WI-079 owns `views/panel/`, the title bar in `views/shell.rs`, `views/session/details.rs` and `widgets/schema_form.rs`. WI-080 owns `views/draft.rs`, `session/prompt_box.rs`, `session/fork.rs`, `session/find.rs`, `session/attachments.rs` and the server create request. WI-081 owns `views/panel/file.rs` and the file state in `views/panel/files.rs` (WI-079 does not change them). In `views/shell.rs`, WI-078 and WI-079 add new functions and change only their own parts.

## 14. Third round of user changes (WI-082 to WI-085)

The user checked the round 2 build and asked for these changes (2026-11-30).

### 14.1 Sidebar (WI-082)

- The thread right-click menu has no "Filter" item in the tree view. The mailbox view keeps it.
- Select mode ends when the user deselects the last selected row.
- The tree view hides settled threads by default. A "Show settled" toggle (kept in local settings) shows them again. A settled thread that has unsettled children stays visible, so the children stay in the tree.
- A child thread (a thread with a parent) gets "Go to parent" in the right-click menu.
- Narrow layout (phone): the rows do not show the Settle button. The long-press menu keeps Settle and Unsettle. The row shows the age in its place.

### 14.2 Title bar actions and panel buttons (WI-083)

- The thread details popover shows only information (project, worktree, git status, links, children). Its action buttons (Rename, Archive, and the other thread actions) move to a new "More" button with an ellipsis icon, next to the details button in the title bar. The button opens a menu, like the sidebar right-click menu.
- A child thread gets a "Go to parent" item in this menu. It opens the parent thread.
- The right panel's "+" and "x" buttons use the same button size, gap and right margin as the title bar's details and panel buttons.

### 14.3 New session view selectors (WI-084)

- The middle of the new session view has three controls in one column, in this order: the project selector, the Local / Worktree selector, and the branch selector.
- The branch selector is a button like the project selector (it shows the selected base branch), not a text input. The branch selector shows only in Worktree mode.
- The project selector and the branch selector open a dialog in the middle of the window (like the rename dialog), not a popover next to the button. The dialog has a search input and a list. The search input does not get the focus when the dialog opens, so a phone does not show the keyboard. A click or a tap on the input gives it the focus.
- The branch dialog uses the branch list API (WI-071). It accepts a branch name that is not in the list when the user types it and presses Enter.

### 14.4 Phone navigation (WI-085)

- In the narrow layout, the sidebar is a full-screen view, as the right panel is. It is the first view after a load.
- A tap on a thread opens the thread view. A tap on "New thread" opens the new session view.
- Back goes one level up: from the thread view to the thread list, from the right panel to the thread view, and from Settings to the view that opened it. The views get a back button in the top left. The browser and Android back gesture do the same: the web build pushes a history entry for each level and goes one level up on `popstate`. Back on the thread list leaves the app as usual.
- A long press must not select the page. Today the whole screen turns blue. The web page sets `user-select: none`, `-webkit-user-select: none`, `-webkit-touch-callout: none` and `-webkit-tap-highlight-color: transparent` on the page and the canvas, but not on the text input that the app uses for the keyboard.
- The desktop layout does not change.

### 14.5 Work items

| Item | Title | Wave | Depends on |
|---|---|---|---|
| WI-082 | Sidebar: menu, select mode, settled in tree, phone rows | 22 | — |
| WI-083 | Title bar More menu and panel buttons | 22 | — |
| WI-084 | New session view selectors as dialogs | 22 | — |
| WI-085 | Phone navigation and long press | 22 | — |

Owners: WI-082 owns `views/sidebar/`. WI-083 owns the title bar in `views/shell.rs`, `views/session/details.rs` and the panel tab bar in `views/panel/`. WI-084 owns `views/draft.rs` and the project and branch pickers. WI-085 owns the narrow layout in `views/shell.rs`, `views/router.rs`, the history hook in `ui/vendor/gpui_web` or `ui/web`, and `ui/web/web/index.html`. In `views/shell.rs`, WI-083 and WI-085 change only their own parts.
