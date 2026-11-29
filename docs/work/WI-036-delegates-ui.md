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

- Plan (codex gpt-6.1-terra, effort high, role design). The main points:
  - Keep the delegate details in the transcript model (`ToolRow`): title, session ID and status. Read `partialResult.details` from live updates and `result.details` from the result. Keep the session ID when a later update has none.
  - Add the `delegate` arm to `render_tool`. The row shows the title, the status dot and "Open". "Open" emits an event that opens `PanelTab::Delegate(key)`.
  - Reuse the session pane in a read-only mode for the tab. It has no prompt box. A bottom bar shows the model, the status and "Open in main view". The action goes through `PerryApp::open_session`, so the unsaved-text guard applies.
  - `Store::open_session` uses a set, not a count. Two views of one session (tab and main view) must not stop the updates when one view closes.
  - Fill `delegates_of` for the "+" menu from the store. Count the delegates of each parent in the snapshot for the sidebar card. Leave delegates out of the rows.
  - Edge cases: missing details (dimmed "Open", fallback title and status), a delegate that is not loaded or was deleted (placeholder), archived parents stay readable. Statuses: `starting` and `running` are active, `done` is ok, `failed` is error, `aborted` is muted.
  - Tests: model tests for partial and final details, a missing ID and the status mapping. Mailbox model test for the count. GPUI tests with the fixture for the row, the tab, the live update, "Open in main view", the "+" menu and the count.
