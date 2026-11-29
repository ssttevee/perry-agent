# WI-036: Delegates tab and transcript rows

- Status: done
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

- Done:
  - Transcript model: `ToolRow.delegate` (`DelegateLink`: title, session ID, `DelegateState`). The link reads `details` of the live update, then of the result message. A later update without a session ID keeps the ID of the result.
  - `render_tool` has the `delegate` arm: bot icon, title, status dot, "Open" (dimmed without a session ID), and a chevron for the result text. "Open" opens the panel and the tab `delegate:<id>`.
  - Delegate tab: `SessionPane::new_read_only` (no header, no prompt box, no dialog) and a bottom bar with the model, the status and "Open in main view" (goes through `open_session`, so the guard applies). `PanelUi.delegates` keeps one pane for each open tab; a closed tab drops its pane. A deleted delegate shows "This delegate is not available."
  - `StoreModel::hold_session` counts the views of a session. The tab and the main view can show one session; the store closes it when the last view goes. A pane that closes before its open task runs closes the session again.
  - Snapshot: `ServerSnapshot.delegates`, `Snapshot::delegate`, `any_session` and `delegates_of`. Client core: `Store::server_delegates`; `load_delegates` now removes delegates of the parent that the answer lacks. The shell, the top bar, rename and follow use `any_session`, so a delegate opens in the main view.
  - "+" menu lists the non-archived delegates of the open session and loads them when the menu opens. The sidebar card shows the count; delegates are never mailbox rows.
  - Tests: 5 model tests (link, partial and final details, lone result, kept ID, mailbox count) and 3 GPUI tests with the fixture (row and tab and live transcript and "Open in main view"; live update and tab close; "+" menu and sidebar count).
- Review (codex gpt-6.1-terra, effort high, role review). Findings and actions:
  - High, `include_delegates=true` on the workspace list could fill the 500-entry limit and push parents out: fixed. The list call is unchanged. The shell loads the delegates of the opened session.
  - Medium, a closed pane could reopen its session through a late open task: fixed (see Done).
  - Medium, a later update without a session ID removed the link: fixed, with a test.
  - Medium, a deleted delegate stayed in the store: fixed in `load_delegates` for the loaded parent. A deletion while the client was offline shows only after that load.
- Checks: `scripts/check-all.sh` and `ui/web/build-web.sh release` pass after the review fixes. The shell skips `load_delegates` in test builds (tokio wake breaks the GPUI test scheduler).
- Not done or different:
  - The sidebar count shows only delegates that the client knows (events, the opened session, the "+" menu). After a restart a parent that was not opened shows no count. The list limit blocks a combined list, so a server count field is needed.
  - No test for the two-view session count (`SessionHold`) and no check in a real window.
  - A delegate in the main view still has the Archive and Rename actions of a normal session.

## Follow-ups

- Add `delegate_count` to the `Session` protocol type (or a counts call), so the sidebar card is right after a restart.
- Hide Archive and the settle keys in the main view of a delegate, and show a link back to the parent.
- WI-035 follow-up: check with a real pi that a message to a delegate before the first run ends joins the same run.
- Show a note that the delegate prompt came from the parent.
