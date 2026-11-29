# WI-034: Transcript, prompt box and draft session

- Status: in-progress
- Wave: 9
- Depends on: WI-042
- Path: `ui/perry-ui` (`views/session/`, `model/transcript.rs`, `model/markdown.rs`, `model/prompt.rs`), `ui/fixture`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`
- Branch: ssttevee/implement-transcript-prompt

## Goal

Render the transcript and the prompt box in the T3 Code style, and replace the New session dialog with a draft session. See `docs/design-v2.md` sections 6 and 9.3.

## Scope

- Transcript column, user bubbles, assistant markdown, hover rows with copy and time, code block header with copy.
- Work log: the "Worked for …" fold of finished turns, tool summary rows, tool rows with expand, the `edit` diff, thinking rows, the "Working for …" timer. Keep the grouping logic in `model/transcript.rs` without GPUI.
- A hook for the `delegate` tool row: render it as a generic tool row now; WI-036 adds the special row. Keep the tool row renderer open for this (a match on the tool name in one place).
- Prompt box card: model picker with the thinking level, steer/follow-up choice while running, round send and stop buttons, Enter and Shift+Enter, queued follow-up cards.
- Draft session (section 6.3): project picker, mode, base branch, the session is made on the first send, the `base_not_commit` repair. Remove the New session dialog.
- Server and protocol for the draft: `thinking` and `client_request_id` in `CreateSessionRequest`, `prompt_error` in the response, migration `0005` (the `client_request_id` column, unique for each user), the idempotent create. Client core and the fixture follow.
- Keep text selection and copy in the transcript (WI-026).

## Acceptance criteria

- Model unit tests: turn folding, tool summary text, running vs. finished turns, queued prompts.
- Server tests: the idempotent create (same `client_request_id` → same session, no second prompt), `prompt_error` when the first prompt fails, `thinking` applied.
- GPUI tests with the fixture: send in a draft makes a session, failed create keeps the text, `prompt_error` opens the session with the text in the prompt box, a retry after a lost answer reuses the id, the `base_not_commit` repair, stop button, expand a tool row, copy.
- `ui/` passes fmt, clippy and tests, and the wasm check.

## Log

### Plan (codex/gpt-6.1-terra, high)

1. Server contract: `thinking` and `client_request_id` in `CreateSessionRequest`; a create response with the session and `prompt_error`. Migration `0005` with a nullable request id and a unique index on `(created_by, client_request_id)`. Claim the id before any side effect. A retry returns the existing session and sends no second prompt. A failed start, thinking or prompt keeps the session and sets `prompt_error`. Client core and fixture follow. Tests: repeated and concurrent ids, per-user ids, first prompt failure, thinking before the prompt.
2. Transcript model (no GPUI): fold each turn from user message to agent end, group tools between assistant texts, summary text per tool category, running vs finished, edit `details.diff` parse, queued prompts. Unit tests.
3. Transcript views: centered column, clipped user bubbles, assistant markdown, hover rows, code block header with copy, work log rows, thinking rows, Working timer, one match on the tool name (the `delegate` row for WI-036), no duplicate title row, token colors. Keep WI-026 selection and focus.
4. Prompt card: model and thinking picker, steer or follow-up, send and stop, Enter and Shift+Enter, queued cards, 208 px limit.
5. Draft: draft pane in `MainView::Draft`, project, mode and base branch, create on first send, one UUID per draft, keep text on failure, `prompt_error` opens the session, move the first-commit repair from the dialog to the draft, remove the New session dialog.
6. GPUI tests with the fixture for each draft case, stop, tool expansion and copy.
- Risks: migration number (0004 is WI-035), small edits in shared files, project and mode changes while a request runs.
