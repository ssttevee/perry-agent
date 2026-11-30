# WI-073: Thread details popover

- Status: done
- Wave: 20
- Depends on: WI-068, WI-071
- Path: `ui/perry-ui/src/views/shell.rs` (title bar), `ui/perry-ui/src/views/session/mod.rs` (header), `ui/perry-ui/src/views/session/parity_view.rs`, `ui/perry-ui/src/views/panel/` (remove the Children tab), new `views/session/details.rs`
- Branch: ssttevee/thread-details-popover

## Goal

Move the session header into a thread details popover, as in T3 Code. See `docs/design-v5.md` section 4. Read the T3 Code files that section 4 names first.

## Scope

- Remove the bar under the title (status, Rename, Archive, More), the title bar "Side chat" button, the "Copy last answer" action and the panel "Children" tab.
- A "Thread details" button in the title bar opens the popover (title and rename, status, model; project, worktree, branches, git status; parent; children list that scrolls; linked threads if WI-072 merged; actions by role; Archive and Delete with a confirm).
- The title bar shows no worktree or git text now (this fixes the phone overlap).
- On a phone, the popover is a full-width sheet.
- A viewer sees no write actions.

## Acceptance criteria

- GPUI tests: open and close (button, Escape, outside click); the children list scrolls with 50 children; a click on a child opens its tab; a viewer sees no write actions; the Children tab is gone; the panel "+" menu still makes a side chat.
- `ui/` passes fmt, clippy and tests.
- A Chrome check by the orchestrator at desktop width and 390 px.

## Log

Plan (codex child, design): keep the popover state in `PerryApp` because the button is in the top bar. The pane gives the numbers of the session. The role comes from the workspace role and the admin flag of `GET /me`. Keep a stored `children` tab as a legacy value and drop it when the tabs load.

What I did:

- New `views/session/details.rs`: the "Thread details" button (info icon, new `info` icon) and the popover. It shows title, status, model, context meter and usage, project, worktree path, branch, base branch, git status, parent (link), children (a list with a max height of 220 px that scrolls) and the actions.
- The popover is a child of the main column. On a phone width (`is_narrow`) it is a sheet that fills the width. It has a max height that fits the window and scrolls.
- Close: the button, `Escape` (`close_overlay`), a click on the layer under it, a session change. It is not closed by a click inside it.
- Actions by role (`caps(...).manage_content`): Rename (the existing rename dialog), Compact now, Reload pi, Archive (confirm text says that an archive is final), and Delete (only for an archived thread, with a confirm). Export as HTML shows for all roles. A viewer sees no write action. A child has no Archive.
- Removed: the bar under the title (`render_header`), the More menu, the context meter button, "Copy last answer", the title bar "Side chat" button, the project, branch and git text of the title bar, the panel "Children" tab and its "+" menu item. The `/stats` popover stays (it opens with `/stats`). The "+" menu and `/side` still make side chats.
- `PanelTab::Children` is gone. A stored `children` tab is read and dropped (test added).
- `SessionPane::archive` is archive only (no restore code). WI-071 may touch the same lines; solve a conflict in favor of this version.
- Client core: `delete_session` (`DELETE /sessions/{s}`), which removes the session and its children from the store.
- Tests: new `details_tests.rs` (open and close by button, Escape and outside click; 50 children scroll; owner actions and the archive confirm; viewer sees no write action; project row). Old tests changed: side chat tests use the "+" menu, header tests use the popover, panel model tests.

Review (codex child): four findings, all fixed except Fork. (1) A delete that finished after the user opened another thread closed that thread: now it closes only if the thread is still open. (2) `Escape` closed a hidden popover in settings and draft views: it now closes it only in a session view. (3) A children error of an old session could show in a new one: the error is kept only for the open session. (4) Fork is missing from the popover: see Follow-ups.

Not done: "Linked threads" (WI-072 is not in `main`); an in-place rename (the popover opens the existing rename dialog); Fork in the popover; Delete of a thread that is not archived (the server needs an archive first).

How I checked: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` in `ui/perry-ui`, then `scripts/check-all.sh`. I did not check in Chrome (the orchestrator does this at desktop width and 390 px). `views::settings::tests::manage_servers_keeps_the_workspace_and_instance_groups` and `parity_tests::alt_enter_steers_and_clear_brings_the_queue_back` failed once each in a full run and passed alone (timing, not related to this item).

### Orchestrator check (2026-11-29)

Chrome, local stack, 1280x800, dark theme:

- The info button opens the popover with title, status, model, project, worktree, branch, base, git status, the side chat child and the actions. The title bar shows no worktree or git text.
- Bug: the popover is see-through. The transcript text draws over the popover rows. Sent back to the child for a fix.
- Problem: the panel "+" menu lists the existing side chat as "Side chat", not with its title ("Session 52e413"). Added to the follow-ups.

Fix after the Chrome check (branch `ssttevee/details-popover-fix`): the popover was a child of the main column before the transcript, so the transcript painted over it. `PerryApp::render` now adds the popover after the main view and wraps it in `deferred(..).with_priority(1)`. It paints last and, with `occlude`, takes the mouse and scroll events. A GPUI test cannot read pixels, so there is no paint-order test. The existing tests check the layer and the click paths. Check by eye: open the popover on a long thread at 1280 px and at 390 px, and scroll the wheel over the popover (the transcript must not move).

### Orchestrator check of the fix (2026-11-30)

Chrome, local stack, `main` e3e8430: at 1280x800 the popover is opaque over a long transcript. At 390 px (DPR 3, touch) it is a full-width sheet under the title bar, opaque, and the title bar has no overlap text. Pass. Small problem: the "Project" section heading and the "Project" row repeat the word.

## Follow-ups

- Show "Linked threads" in the popover when WI-072 is in `main` (a `Session` link list or `GET /sessions/{s}/links`).
- Add "Fork" to the popover. Fork needs an entry id today (`fork_from_message`). Decide what "fork the whole thread" means (the last entry), then add the action.
- Rename in place in the popover (now it opens the rename dialog).
- Merge WI-071: its removal of "Restore" in `session/mod.rs` and `parity_view.rs` conflicts with this item. Keep this item's version.
- Close the popover when the panel sheet opens on a phone (a click on a child already closes it).
- The panel "+" menu lists children with the kind label ("Side chat"), not with the thread title (found in the orchestrator check).
- The "Project" heading and the "Project" row repeat the word in the popover (found in the orchestrator check).
