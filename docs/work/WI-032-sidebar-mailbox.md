# WI-032: Sidebar mailbox and workspace switcher

- Status: in-progress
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
