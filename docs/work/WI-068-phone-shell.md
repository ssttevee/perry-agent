# WI-068: Phone shell: keyboard, drawer drag, tabs, context menu

- Status: done
- Wave: 19
- Depends on: —
- Path: `ui/vendor/gpui_web`, `ui/web`, `ui/perry-ui` (shell, panel tab strip, new `widgets/context_menu.rs`, local settings)
- Branch: ssttevee/phone-shell-touch-tabs

## Goal

Fix the phone problems 1 to 3 of `docs/design-v5.md` section 2, and add the shared context menu widget and the tab menu (section 10).

## Scope

- Keyboard: the software keyboard must not cover the prompt box or the terminal. Find the cause first (canvas size against `visualViewport` and the layout viewport, `interactive-widget=resizes-content`). Write it in the log.
- Drawer drag: a horizontal drag of the sidebar drawer must not scroll the transcript, and a vertical scroll must not move the drawer. Decide the gesture after a small move (about 8 px) and keep it to the end of the touch.
- Tabs: show the close button on the active tab on touch devices and at narrow width. Long press on a tab opens the tab menu.
- `widgets/context_menu.rs`: right-click on desktop and web, long press on touch (about 500 ms, no move). Items with icon, label, optional key hint, separator, off state. Closes on pick, Escape, outside click. Stays in the window bounds.
- Tab menu: Close, Close others, Close to the right, Close all.
- Keep the open panel tabs of each thread in local settings, so that a side chat tab stays after a reload (iteration 4 follow-up). Keep it small: the tab kinds and ids, for at most 20 threads.

## Acceptance criteria

- GPUI tests: the tab menu actions, the long press timing, the drag direction lock, the kept tabs after a new window.
- A CDP check at 390 px, DPR 3 with touch emulation: the tab close button works; a drawer drag does not change the transcript scroll position. Simulate a keyboard (change the `visualViewport` size or the window height) and show that the prompt box stays visible. Describe the check in the log.
- `ui/` passes fmt, clippy and tests. List the `gpui_web` changes in `ui/vendor/gpui_web/PERRY.md`.

## Log

### Plan

Codex plan (gpt-6.1-terra, high), short:

- Keyboard: the canvas is held at its keyboard-free height while text input is armed, but the Perry root used `size_full`. Size and place the root at `Window::visual_viewport_bounds()`. Do not use `ime` insets (they would count the keyboard twice).
- Drawer: make the drawer layer occlude scroll. GPUI already locks a pan to one axis after 8 px and has a 500 ms long press, so no new gesture code is needed. No swipe-to-close in this item.
- Context menu: state with an anchor and entries, a pure `place` function, one overlay at the shell root, Escape through `close_overlay`.
- Tabs: close button on the active tab at narrow width or after touch input, menu on the tab under the pointer, store the tabs as tagged kinds and ids.

### Cause of the keyboard problem

`gpui_web` holds the canvas height (inline style) while a text input is armed. With `interactive-widget=resizes-content` the layout viewport gets smaller, but the canvas keeps its height, and only the visual viewport shows the keyboard-free part. `gpui_web` already gives this part as `visual_viewport_bounds()`. `PerryApp` did not use it, so the prompt box lay below the visible part. Check at 390x844, then viewport 390x500: the canvas stayed 844 px high and `visualViewport.height` was 500.

### Done

- `views/shell.rs`: the root layout follows `visible_area(window)` (`visual_viewport_bounds` cut to the window; an empty area gives the window). No `gpui_web` change was needed.
- Drawer: the narrow drawer layer (`sidebar-drawer`) is `.occlude()`. A drag on the scrim or the drawer does not reach the transcript.
- `widgets/context_menu.rs`: `ContextMenu`, `MenuEntry`, `MenuItem` (icon, label, key hint, off state), separator, `place` (flip and clamp to the bounds, pure), `open_on` (right-click and long press), `render` (backdrop closes on a click outside). `PerryApp::open_context_menu` and `close_context_menu`; `Escape` closes the menu first.
- Tab menu (`views/panel/tab_menu.rs`): Close, Close others, Close to the right, Close all. Items that would do nothing are off. `model::panel::CloseScope` and `PanelModel::close_scope` have the logic. A close of one tab asks about a running terminal as before. A close of several tabs only removes the terminal tabs (the server keeps the terminals). This needed `pub(crate)` on `find` and `drop_terminal_tab` in `views/panel/terminal.rs` (one word each).
- The active tab shows its close button at a window width under 700 px or after a touch input.
- Kept tabs: local setting `panel.tabs` (`PanelTabsSetting`): the newest 20 sessions with the kinds and ids of their tabs and the active tab. Terminal tabs are not kept (the panel must not show a terminal that the server did not confirm). Bad data is cleaned on load.
- `ui/web/scripts/serve-fixture.mjs` serves the web build with a proxy to a fixture, and `ui/README.md` describes it.

### Review

Codex review (gpt-6.1-terra, high). Three findings, all fixed:

- High: a close of several tabs with several running terminals asked only for the last one. Fix: a close of several tabs removes the terminal tabs without a question.
- High: the 20 session limit removed sessions from the live model. Fix: the limit applies only to the stored list. A session with only terminal tabs takes no slot.
- Medium: an active terminal gave no active tab after a reload. Fix: the last kept tab is active then.

### Checks

- `ui/` tests: `model::panel` (close scopes, kept tabs, limit, bad data), `widgets::context_menu` (placement), `views::phone_tests` (visible area, the close button at 390 px, right-click menu, Escape, click outside, each menu action, long press timing, short touch, a touch that moves, kept tabs in a new window). `ui/` fmt, clippy, tests (384 passed) and the wasm check pass. `scripts/check-all.sh` stops in the root workspace at `perry-server` `db::tests::migration_0010_adds_the_fork_point_and_keeps_the_rows` (sqlx "index out of bounds" in the full parallel run, twice). The test passes alone. This branch has no change in `crates/`, so the failure is not from this item (a follow-up for the orchestrator).
- CDP check (Chrome 158 over remote debugging, own tab, 390x844, DPR 3, touch emulation, release web build, fixture server through `serve-fixture.mjs`; the driver script was in the scratchpad, not in the repo):
  - Keyboard: tap the prompt box, then `Emulation.setDeviceMetricsOverride` to 390x500 (like a keyboard with `resizes-content`). The canvas stayed 844 px high, and the prompt box was fully visible at the bottom of the 500 px screen.
  - Tabs: Files and Children tabs open; the active tab showed an "x" and a tap on it closed the tab. A 700 ms press on a tab opened the menu with the four commands.
  - Drawer: "Long session" (400 rows) open at the end of the transcript. Open the drawer; horizontal swipe and vertical swipes up and down on the scrim; tap the scrim. The screenshot of the transcript was the same as before (only the caret blink differed).

### Not done

- No swipe-to-close gesture for the drawer (there is no drawer drag in the app; the scope text assumed one).
- No real Android keyboard check (the keyboard was simulated by a viewport change).
- The kept `Delegate` and `Chat` tabs are not checked against the session list. A tab of a deleted session stays until the user closes it.
- The CDP driver is not in the repo.

### Orchestrator check (2026-11-29)

Chrome, local stack (LAN URL), 390 px, DPR 3, touch emulation:

- The active panel tab shows its close button.
- A 750 ms press on the tab opens the tab menu. "Close others" and "Close to the right" are off with one tab. "Close" on a running terminal asks first, and then closes the tab.
- Not checked here: the real software keyboard (the user checks on the Pixel 9a). The title bar text overlap stays until WI-073.

## Follow-ups

- Swipe-to-close for the drawer, if the user wants it.
- Remove kept tabs of sessions that no longer exist.
- A larger touch target for the tab close button (16 px now).
- Use the context menu in other places (design-v5 section 10): file rows, sessions, links.
