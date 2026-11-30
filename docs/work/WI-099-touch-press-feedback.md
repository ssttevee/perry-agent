# WI-099: Touch press feedback

- Status: todo
- Wave: 27
- Depends on: —
- Path: `ui/perry-ui/src/views/sidebar/`, the shared row and menu styles in `ui/perry-ui`, the web host touch code
- Branch:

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

## Follow-ups
