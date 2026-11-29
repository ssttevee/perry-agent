# WI-036: Delegates tab and transcript rows

- Status: in-progress
- Wave: 10
- Depends on: WI-032, WI-034, WI-035
- Path: `ui/perry-ui` (`views/session/`, `views/panel/`)
- Branch: ssttevee/implement-delegates-ui

## Goal

Show delegates in the parent transcript and in right panel tabs. See `docs/design-v2.md` section 7.4.

## Scope

- The `delegate` tool row: title, status dot, "Open". Link it to the delegate session by `details.session_id` of the tool update or result.
- The `delegate:<id>` tab: the live transcript of the delegate (reuse the transcript view of WI-034), no prompt box, and a bottom bar with the model, the status and "Open in main view".
- The delegates of the open session in the "+" menu of the right panel.
- The card row of the sidebar shows the number of delegates (WI-032 has the slot).

## Acceptance criteria

- GPUI tests with the fixture: the delegate row, open the tab, live update of the delegate transcript, "Open in main view".
- `ui/` passes fmt, clippy and tests, and the wasm check.

## Log
