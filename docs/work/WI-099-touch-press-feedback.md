# WI-099: Touch press feedback

- Status: done
- Wave: 27
- Depends on: —
- Path: `ui/perry-ui/src/views/sidebar/`, the shared row and menu styles in `ui/perry-ui`, the web host touch code
- Branch: ssttevee/touch-press-feedback

## Goal

See `docs/design-v6.md` section 11.5. On the Pixel, a long press no longer turns the screen blue, but nothing shows which row the user presses.

## Scope

- On touch, a press on a row shows the hover highlight from the touch start until the touch end, the start of a scroll, or a cancel. A long press keeps it until the context menu opens.
- Rows: sidebar sessions and folders, menu items (context menu, More menu, panel "+" menu), Settings list rows, dialog list rows (project and branch pickers).
- Find how touch events reach GPUI in the web host (WI-085 added the touch code), and whether GPUI hover styles can follow a touch. Prefer one shared mechanism over a change in each view.
- Do not show a highlight after a scroll starts.

## Acceptance criteria

- GPUI tests for the press state if the mechanism is in `perry-ui`.
- A Chrome check at 390 px with touch emulation: a held touch on a session row shows the highlight; a swipe does not.
- `scripts/check-all.sh` passes.

## Log

- Cause: GPUI draws hover styles from the mouse position, and only when the last input was not a touch. The web backend sent only `Touch` events for a touch. A touch moved no mouse position, so no row showed a hover. A tap or a long press showed it late or not at all.
- Plan (codex design child): one shared change in the web backend, not a change in each view. I followed it, with one fix from the review (below).
- Done: `ui/vendor/gpui_web/src/events.rs` and `window.rs` (listed in `ui/vendor/gpui_web/PERRY.md`, item 6).
  - After the `Touch` start event of the first touch, a synthetic `MouseMove` (no button) goes to the touch position. The hover shows for every `.hover()` and `group_hover` style: sidebar rows, menu items, the "+" menu, Settings rows and dialog list rows.
  - A move inside the touch slop (8 px) sends the `Touch` move event and the synthetic move again, because a touch event sets the touch modality and hides the hover. A long press keeps the hover until the finger lifts, or until the menu covers the row.
  - The hover clears when the touch ends (after the `Touch` end event, so a tap still works), is cancelled, or passes the slop (at each move, because GPUI sets the mouse position at each scroll step). The clear is a `MouseMove` to an off-canvas position, and then a `Touch` cancel with an unused id, which sets the touch modality again.
  - `TouchHover` keeps the owner touch. A second touch does not take the hover. It has a unit test. The `gpui_web` crate is outside both workspaces, so `cargo test` does not run that test. It compiles in the wasm check.
  - Mouse input is not changed.
- Review (codex): two findings, both fixed. (1) The synthetic move came before the touch event, so the touch modality hid the hover. (2) After a clear, the last input stayed a mouse move, which can change a layout that tests `last_input_was_touch()` (the right panel tab bar). Now the move comes after the touch event, and the clear restores the touch modality.
- Not done: no GPUI test in `perry-ui`, because the mechanism is in the web backend. No browser check (the orchestrator does it). The momentum of a fling after a pan sets the GPUI mouse position inside GPUI, and the backend cannot see it. A row under the release point could show the hover during a fling. I did not find a fix without a GPUI change.
- The web host (`ui/web`) has no change.
- Checks: fmt, clippy (root and `ui/`), the root tests and the wasm check pass. In the `ui/` tests, the known flaky tests failed under machine load (`a_one_mebibyte_single_line_draws_in_wrap_mode`, `manage_servers_keeps_the_workspace_and_instance_groups` three times in a full run, and the server test `the_real_executor_enrolls_connects_and_runs_a_command` once). Each passes alone, and the `perry-ui` suite passed in a later full run. `check-all.sh` stops at the first failure, so I ran the later steps by hand.

### What to check in Chrome (390 px, touch emulation)

- Hold a touch on a sidebar session row: the row shows the hover colour from the touch start. After 500 ms the context menu opens.
- Lift the finger on a tap: the thread opens, and no row stays highlighted.
- Swipe on the list: no row shows the hover after the first 8 px of movement. Check a fling: the list must show no highlight while it slides.
- Hold a touch on a menu item (context menu, More menu, panel "+" menu), a Settings row and a project or branch picker row: each shows the hover.
- A tooltip can show with the hover on a long hold (tooltips show on hover). Check that it does not hide the context menu.
- Mouse on the desktop: hover works as before.

### Orchestrator check (2026-11-30)

- Chrome, 390x844 with touch, after the redeploy of `main`: a held touch on "Session 375ad4" shows the row highlight at 250 ms, and the context menu opens at about 500 ms. A swipe scrolls the list and shows no highlight.

## Follow-ups

- If a fling shows the hover, add a touch-hover state to GPUI (a patch of the gesture recognizer), or stop the momentum scroll positions from moving the mouse.
