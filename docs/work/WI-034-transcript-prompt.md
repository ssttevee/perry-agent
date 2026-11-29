# WI-034: Transcript, prompt box and draft session

- Status: todo
- Wave: 9
- Depends on: WI-031
- Path: `ui/perry-ui` (`views/session/`, `model/transcript.rs`, `model/markdown.rs`, `model/prompt.rs`), `ui/fixture`
- Branch:

## Goal

Render the transcript and the prompt box in the T3 Code style, and replace the New session dialog with a draft session. See `docs/design-v2.md` sections 6 and 9.3.

## Scope

- Transcript column, user bubbles, assistant markdown, hover rows with copy and time, code block header with copy.
- Work log: the "Worked for …" fold of finished turns, tool summary rows, tool rows with expand, the `edit` diff, thinking rows, the "Working for …" timer. Keep the grouping logic in `model/transcript.rs` without GPUI.
- A hook for the `delegate` tool row: render it as a generic tool row now; WI-036 adds the special row. Keep the tool row renderer open for this (a match on the tool name in one place).
- Prompt box card: model picker with the thinking level, steer/follow-up choice while running, round send and stop buttons, Enter and Shift+Enter, queued follow-up cards.
- Draft session (section 6.3): project picker, mode, base branch, the session is made on the first send, the `base_not_commit` repair. Remove the New session dialog.
- Keep text selection and copy in the transcript (WI-026).

## Acceptance criteria

- Model unit tests: turn folding, tool summary text, running vs. finished turns, queued prompts.
- GPUI tests with the fixture: send in a draft makes a session, stop button, expand a tool row, copy.
- `ui/` passes fmt, clippy and tests, and the wasm check.

## Log
