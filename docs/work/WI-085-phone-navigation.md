# WI-085: Phone navigation and long press

- Status: done
- Wave: 22
- Depends on: —
- Path: narrow layout in `ui/perry-ui/src/views/shell.rs`, `views/router.rs`, `ui/vendor/gpui_web` or `ui/web`, `ui/web/web/index.html`
- Branch: ssttevee/phone-navigation-long-press

## Goal

Make the phone layout a stack of full-screen views with back navigation, and stop the long-press page selection. See `docs/design-v5.md` section 14.4.

## Scope

- Narrow layout: the sidebar is a full-screen view and the first view after a load (replace the drawer).
- A tap on a thread opens the thread view; a tap on New thread opens the new session view.
- A back button in the top left of each view, and browser or Android back through the history API (`pushState`, `popstate`): thread to list, panel to thread, Settings to the view that opened it.
- CSS in `index.html`: no page selection and no tap highlight on a long press. The keyboard text input still works.
- The desktop layout does not change.

## Acceptance criteria

- GPUI tests for the view stack and the back steps (a test hook in place of the browser history).
- The orchestrator checks the long press and the back gesture in Chrome with touch emulation.
- `ui/` passes fmt, clippy and tests. A Chrome check by the orchestrator at desktop and 390 px.

## Log
- Plan (codex design child): keep an explicit nav depth and a small history state machine; guard Settings exit through `navigate`; the host owns the popstate closure; self-heal when a back step does not finish. I followed it with a depth number: 0 list, 1 thread, draft or Settings from the list, 2 panel sheet or Settings from a thread.
- Done: `Host::set_nav_depth` and `Host::nav_pops` (no-op on desktop). `PerryApp::nav_depth`, `nav_up`, `show_list` and `on_nav_pop` in `views/shell.rs`. The narrow thread list is a full-screen view (`thread-list-view`, first view after load). The top-left button in the narrow top bar is now Back (it goes to the list). Escape no longer closes the list. Settings opened from the list return to the list.
- Web: `WebHost` pushes one history entry for each level (state `perryDepth`, URL unchanged), uses `history.go` to go down, and sends `popstate` depths to the app. The render sets the depth again, so a step that does not finish (an unsaved-text dialog) repairs the history.
- `index.html`: `user-select`, `-webkit-touch-callout` and tap highlight off for page and canvas; `textarea` and `input` keep selection.
- Tests: new GPUI test `the_narrow_layout_is_a_stack_of_views_with_back_steps` with a recording host; the old drawer test follows the new first view.
- Not done: no back button inside the full-screen panel (the panel tab bar belongs to WI-083; the panel has its X button and the history step). No Chrome check (the orchestrator does it).
- Review (codex): three findings. (1) A reload at depth 2 leaves old entries: fixed; the entries carry a per-load `perryRun` tag, and an entry of an earlier load becomes depth 0. (2) A new view while `history.go` runs could push at the wrong entry: fixed; the host queues the depth until the `popstate` of the `go` arrives. (3) The full-screen panel has no top-left Back button: not done, the tab bar belongs to WI-083 (follow-up); the X button and the history step close it.
- Checks: `ui/` fmt and clippy pass, the wasm clippy of `perry-web` passes, and the `perry-ui` tests pass (512). The timing test `a_one_mebibyte_single_line_draws_in_wrap_mode` failed under a machine load of 40 and passed on a rerun (known flake). The full `check-all.sh` stopped at that failure, so the steps after the `perry-ui` tests did not run in that pass.

## Follow-ups

- Add a top-left Back button to the full-screen panel tab bar (after WI-083).
- Check in Chrome with touch emulation: long press, Android back gesture, reload at depth 2.

### Orchestrator check (2026-11-30)

Chrome, LAN stack, 390 px with touch emulation: pass.

- The thread list is the first view after a reload. A tap on a thread opens it with a Back arrow, and `history.length` grows by one.
- The panel button opens the full-screen panel. `history.back()` goes to the thread, and a second `history.back()` goes to the list.
- Settings has a Back button; `history.back()` goes to the list.
- A long press on the transcript and on a row selects no text (`getSelection()` is empty). The row long press opens the menu.
- Not checked: a real Android back gesture (the user checks it on the Pixel).
