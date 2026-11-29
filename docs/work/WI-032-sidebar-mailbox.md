# WI-032: Sidebar mailbox and workspace switcher

- Status: done
- Wave: 9
- Depends on: WI-030, WI-042
- Path: `ui/perry-ui` (`views/sidebar/`, `model/`)
- Branch: ssttevee/implement-wi-032-sidebar-mailbox

## Goal

Replace the Tree, Active, Recent and Servers views of the sidebar with the workspace switcher, the header row and the mailbox. See `docs/design-v2.md` section 4.

## Scope

- Workspace switcher button and popover (section 4.1), with the current workspace kept in the local settings.
- Header row (section 4.2): search with keyboard highlight, project filter popover with multi-select, New session button (it opens the `Draft` route of WI-031).
- Mailbox (section 4.3): Active rows, Working and Settled shelves at the bottom, collapse state in the local settings, card and slim rows, Settle and Unsettle on hover, `mod+shift+s`, open next after settle, mark seen on open, "Show N more" for Settled.
- Keep the grouping, sorting and filter logic in `model/` without GPUI, with unit tests.
- Remove the old sidebar views and the code that only they use.
- `mod+n` opens a new draft.

## Acceptance criteria

- Model unit tests: group rules (working grace 2 s, `waiting_ui` in Active, settle then activity, auto-settle), sort orders, search, project filter.
- GPUI tests with the fixture: switch workspace, settle/unsettle, shelves collapse, search and Enter, project filter.
- `ui/` passes fmt, clippy and tests, and the wasm check.

## Log

### Plan (codex/gpt-6.1-terra, high)

- Files: `model/mailbox.rs` (pure list model), `views/sidebar/{switcher,header,mailbox}.rs`, `sidebar/mod.rs` stays the one entry. Shared edits only for registration (shell actions, `model/mod.rs`).
- Model: `WorkspaceKey`, `MailboxRow`, `Mailbox { active, working, settled }`, `build_mailbox(snapshot, workspace, marks, filter, query, now_ms)`. It calls `mailbox_state` for each session and sorts by `sort_ms` with the session ID as tie-breaker. Pure helpers: workspace fallback, project selection, search, next Active row.
- Local keys: current workspace, project selection for each workspace, collapse flags of the two shelves (collapsed by default).
- Popovers: no popover widget exists. Use GPUI overlay primitives. Close on select, Escape or outside click.
- Clock: pass `now_ms` into the model. A cancellable timer re-renders at the next grace or auto-settle boundary, and for relative times.
- Marks: Settle and Unsettle call `put_session_marks` with only `settled`. Seen is written after the guard passes and the session opens.
- Server actions of the old Servers tab: keep sign in in the switcher and "Add server" without a server. WI-033 must keep add, remove, reconnect and global config in its Servers section.
- Tests: model (fallback, group rules, boundaries, sort, search, filter, next row); GPUI with the fixture (switch, settle/unsettle/seen, collapse, search keys, project filter, shortcuts, pagination).
- Risks: marks are not in the snapshot (refresh on `Change::SessionMarks`), the stale marks race of WI-030, shared shell edits.

### Review (codex/gpt-6.1-terra, high)

- High: "Manage servers…" opens the global config, and "Remove server" was gone. Fixed: the server row of the switcher has "Remove" with a second click to confirm (not on the web). Test added.
- Medium: the clock timer could sleep 30 s and miss a run that started. Fixed: the timer wakes every second and redraws each second only while a session runs.
- Medium: the Settings button used the workspace of the open session, not the shown one. Fixed: it uses the workspace of the sidebar (`current_workspace`, which follows the open session). Test added.
- Medium: the next row after "Settle" was chosen before the write ended. Fixed: `next_after_settle(order, settled, active_now)` picks from the rows that are still Active after the write. Model test added.
- No critical or low findings.

### Done

- `model/mailbox.rs` (no GPUI, 18 unit tests): `WorkspaceKey`, the local settings keys (`sidebar.workspace`, `sidebar.project_filter`, `sidebar.working_open`, `sidebar.settled_open`), `resolve_workspace` (stored workspace, else the first workspace of the first connected server), `switcher_tree`, the project filter helpers, `build_mailbox` (calls `mailbox_state`, sorts by `sort_ms`, session ID as tie-breaker), `search_results`, `move_highlight`, `next_after_settle`, `shelf_view` and `settled_limit` (10, then 25 more), `row_status`, `relative_time`.
- `ServerSnapshot` has the marks of the user (`marks`). A `Change::SessionMarks` already refreshes the snapshot.
- `views/sidebar/`: `switcher.rs` (button, popover with servers and workspaces, filter field above 8 workspaces, "Sign in" and "Retry" on a server row, "Add server…", "Manage servers…"), `header.rs` (search with Up, Down, Enter and Escape; project filter popover with Shift+click; New session), `mailbox.rs` (card rows 78 px, slim rows 36 px, shelves at the bottom with a count, "Show N more", Settle and Unsettle on hover), `mod.rs` (state and commands). The popovers are drawn by `sidebar::render_overlay` over the window, so that a click outside closes them.
- Commands: `set_settled` (writes only `settled`, then opens the next Active row or shows the empty state), `mark_open_seen` (after the guard, when the session has a result that the user has not seen; also when the open session finishes), `new_draft` (`mod+n` and the button; uses the only selected project, calls `open_draft`), `settle_open_session` (`mod+shift+s`, settles or unsettles). `follow_session` shows the workspace of a session that opens.
- Removed: the Tree, Active, Recent and Servers views, `model/tree.rs`, `model/merged.rs`, `PerryApp::open_new_session` (the dialog types stay for WI-034), the old `Tab` state. `ui/desktop/tests/two_servers.rs` uses the mailbox model now.
- `Host::now_ms` (default: system clock; the web host overrides it, because the system clock does not work on wasm). A test host fixes the time.
- `TextInput` (single line): Up and Down propagate, so a parent can use them. Multi-line input is unchanged.
- Tests: 14 GPUI tests with the fixture (switch workspace and the stored choice, settle and unsettle, next row and "nothing", seen on open, shelves and their settings, search with arrows, Enter and Escape, project filter and draft project, `mod+n`, "Manage servers…", Settings target, server removal). `scripts/check-all.sh` and `ui/web/build-web.sh release` pass.

### Not done

- No check by eye in a real window or browser (no GUI access here). The popover positions are fixed numbers (below the switcher and the header row) and were not seen.
- The search field is the shared `TextInput` (38 px high), not 32 px.
- Delegate sessions are not left out of the list, because the protocol has no field for them yet (WI-035). `MailboxRow::delegates` is 0, and line 3 of the card has the slot for the count.
- The Settled shelf paging has a model test but no GPUI test.
- The disk was full during the work (other worktrees). The check run used `CARGO_INCREMENTAL=0`.

## Follow-ups

- WI-033: add a Servers section to the settings (add server, remove, reconnect, global config). Then retarget `PerryApp::open_manage_servers` (`views/sidebar/mod.rs`) to that section, and remove "Remove" from the switcher if the section has it. Until then "Manage servers…" opens the global config layer of the current server.
- WI-034: `open_draft` shows the placeholder until the Draft view exists. `open_new_session` and its dialog flow are gone from the shell; remove `NewSessionDialog` when the Draft view replaces it. If WI-034 edits `views/shell.rs` near `select`, keep the two calls `follow_session` and `mark_open_seen`.
- WI-036: fill `MailboxRow::delegates` in `model/mailbox.rs` (`build_mailbox`), skip delegate sessions there, and add their count to the card meta line.
- Add a counter (for example `updated_rev`) to `SessionMarks`, so that the client orders a loaded value and an event (WI-030 follow-up).
- The sidebar footer has only Settings. Other footer actions (section 9.1) are not planned yet.
- Auto-settle for an out-of-date `settled_rev`: still open (WI-030). The mailbox follows `mailbox_state`.
