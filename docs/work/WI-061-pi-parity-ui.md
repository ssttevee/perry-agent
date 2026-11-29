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

### Plan

Codex made the plan. I changed three points (the reasons are in "Done").

- Model (no GPUI types): `model/command_menu.rs` (merge the endpoint commands with the Perry actions, filter, selection) and new helpers in `model/prompt.rs` (parse `!` and `!!`, restore queue texts).
- Rows: the placeholder notes become `Row::Custom`, `Row::Compaction` and `Row::BranchSummary`. Live state from `ParityView` becomes rows at the end of the list: `Row::Compacting`, `Row::Retry`, `Row::LiveBash`, `Row::ExtensionError`.
- Custom message hook: `render_custom_message` in `views/session/transcript.rs` is the one place that maps a `customType` to a renderer. WI-065 adds its two types there.
- `TextInput` gets an opt-in key capture mode: it emits `KeyEvent` for Up, Down, Tab, Escape and Alt+Enter, and the owner can consume the key. Alt+Enter has a new binding.
- Extension UI: toasts, status chips and widget lines in the session pane. The pane keeps the last shown `seq`, so a replay does not show a toast again.
- Stats: `refresh_stats` when a pane opens. The meter and the popover are in the session strip above the transcript. The strip has one line on a phone.
- Session menu: "Export as HTML" and "Copy last answer". `Host::save_file` is new (web: browser download; desktop: the Downloads folder).
- Fixture and GPUI tests with the `Rig` pattern of `side_chat_tests.rs`.


### Review

Codex reviewed the diff. It found one P1 and two P2 problems. I fixed all three and added a test for the third.

- P1: `refresh` ran before `init_parity`. An old `set_editor_text` request or an old notice from a cached view could show again, and an old editor text could replace a new draft. Fix: `init_parity` runs first.
- P2: a failed command request stayed failed. Now the menu asks again when it opens again.
- P2: a popover (stats or session menu) had no click-outside close. Now a transparent layer under the popover closes it on a click.

## Follow-ups
