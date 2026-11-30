# WI-083: Title bar More menu and panel buttons

- Status: done
- Wave: 22
- Depends on: —
- Path: title bar in `ui/perry-ui/src/views/shell.rs`, `views/session/details.rs`, the panel tab bar in `views/panel/`
- Branch: ssttevee/title-bar-more-menu

## Goal

Move the thread actions out of the details popover into a More menu, and align the panel buttons. See `docs/design-v5.md` section 14.2.

## Scope

- The details popover shows only information. Its actions move to a new "More" (ellipsis) button next to the details button, which opens a menu.
- "Go to parent" in the More menu of a child thread opens the parent.
- The panel "+" and "x" buttons have the same size, gap and right margin as the title bar buttons.

## Acceptance criteria

- GPUI tests: the popover has no action buttons; the More menu has the actions; Go to parent opens the parent; the panel buttons and the title bar buttons have equal bounds sizes and right margins.
- `ui/` passes fmt, clippy and tests. A Chrome check by the orchestrator at desktop and 390 px.

## Log

Plan (codex child, design): reuse `widgets::context_menu` for the More menu; keep the menu builder in `session/details.rs`; move the Archive and Delete confirm to its own overlay; keep the Parent row in the popover (it is information); set the panel buttons to the title bar size, gap and margin.

What I did:

- New "More" button (`more-button`, new `ellipsis` icon) next to the details button. It opens the context menu: Go to parent (a child only), Rename, Export as HTML, Compact now, Reload pi, Archive, Delete. The role rules are the old rules: a viewer has only Export; a child has no Archive; an archived thread has Delete and no Compact, Reload or Archive.
- Go to parent calls `open_session`, the same path as a sidebar row.
- The popover has no action button now. The Archive and Delete confirm is a card under the title bar (`render_details_confirm`).
- The popover, the More menu and the confirm exclude each other. Escape, a click outside and a session change close them.
- The panel tab bar: "+" and "x" are 28 px (`TOP_BAR_BUTTON`), the gap is `gap_2` and the right padding is `pr_4`, as in the title bar.
- Tests: new tests in `details_tests.rs` (popover has no action; menu entries by role; exclusion and cleanup; Go to parent; bounds of the buttons with the panel closed and open). Old tests of `details-*` buttons now use the menu.

Review (codex child), two findings, both fixed: (1) `more_menu_open` was reset by `open_context_menu`, so a session change did not close the menu and the old menu could archive the new session: the flag is set after the call, and a test covers it. (2) An instance admin saw only Export on the first open, because the admin lookup is async: the menu is rebuilt when the lookup ends.

Added after the WI-085 merge (orchestrator request): in the full-screen panel (a phone window) the tab bar has a Back button (`panel-back`, left arrow) in the top left. It calls `nav_up`, the path of the top-left Back button and of the browser back step: the sheet closes and the thread view shows. A wide window has no such button. Test: `a_full_screen_panel_has_a_back_button_that_goes_to_the_thread`. Merged `main` (one conflict in `PerryApp::new`: kept both `more_menu_open` and the new `sidebar_open: true`).

Not done: icons in the menu items (no matching icon files; the tab menu has none); a danger color for Delete (the menu widget has no style for it); the menu opens at the click position, not under the button.

How I checked: `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test` in `ui/perry-ui`, then `scripts/check-all.sh`. No Chrome check (the orchestrator does it).


## Follow-ups

- Add a danger style to the menu widget and use it for Delete.
- Anchor the More menu under the button (use the bounds of the button).

### Orchestrator check (2026-11-30)

Chrome, LAN stack, desktop 1280 px and 390 px with touch: pass.

- The More button opens Go to parent, Rename, Export as HTML, Compact now and Reload pi for a child thread. The details popover has no action buttons.
- The details and More buttons are 36 px apart with a 30 px right margin. The panel "+" and "x" have the same distance and margin.
- At 390 px the full-screen panel has a Back arrow in the top left.
