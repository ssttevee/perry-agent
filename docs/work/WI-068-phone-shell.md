# WI-068: Phone shell: keyboard, drawer drag, tabs, context menu

- Status: in-progress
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

## Follow-ups
