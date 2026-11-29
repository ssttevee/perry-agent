# WI-061: Pi parity UI

- Status: in-progress
- Wave: 16
- Depends on: WI-060
- Path: `ui/perry-ui`, `ui/fixture`
- Branch: `ssttevee/pi-parity-session-ui`

## Goal

Show the WI-060 features in the session view. See `docs/design-v4.md` section 7.2.

## Scope

- Command menu on "/" at the start of the prompt box: commands from the endpoint plus Perry actions (`/compact`, `/export`, `/reload`, `/side` (creates a side chat with the existing API), `/stats`). Arrow keys, Enter, Escape, filter as the user types.
- `!cmd` and `!!cmd` through the bash endpoint; a live bash row.
- Alt+Enter steers while the agent runs; the queue row gets "Clear" (texts go back to the prompt box).
- Top bar: context use meter and a popover with tokens and cost.
- Rows: compaction status and collapsed summary, retry status with "Stop retry", custom messages (markdown, `customType` label, hidden when `display` is false; a hook so that WI-065 can render its own custom types), branch summary, extension errors.
- Extension UI: toasts for `notify`, status chips for `setStatus`, widget lines for `setWidget`, prompt text for `set_editor_text`.
- Session menu: "Export as HTML" (download on web, save on desktop) and "Copy last answer".
- This item owns the prompt box. Leave clear places for images (WI-062), the merge chip (WI-065) and message hover actions (WI-064).

## Acceptance criteria

- GPUI tests with the fixture for: the menu (filter, pick, Escape), `!ls`, steer, queue clear, compaction rows, a custom message, a toast, a status chip, the context meter.
- `ui/` passes fmt, clippy and tests. The orchestrator checks it in Chrome with `strata`.

## Log

## Follow-ups
