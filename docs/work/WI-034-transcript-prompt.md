# WI-034: Transcript, prompt box and draft session

- Status: done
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

### Review (codex/gpt-6.1-terra, high)

- High: a repeated create could return a session that the first call still rolled back. Fixed: one lock for each `(user, client_request_id)` in `api/sessions.rs`. A repeat waits for the first call.
- High: a repeated create lost the `prompt_error` of the first call. Fixed: migration `0005` also has `create_error`. The server keeps the error, and a repeat returns it. Test added.
- Medium: text that the user typed in the draft during the request was lost. Fixed: the draft puts the current text into the new session when it differs from the sent text.
- Medium: the clip of a long user message depended on a count of characters. Changed to an estimate of the wrapped lines with a narrow line width. It can still show "Show full message" for a text that fits. That does no harm. A real measure needs a layout pass (follow-up).

### Done

- Server: `CreateSessionRequest.thinking` and `client_request_id`, `CreateSessionResponse` (session fields and `prompt_error`), migration `0005` (`client_request_id` unique for each user, `create_error`), idempotent create (201 first, 200 for a repeat), thinking set before the prompt, failed start, thinking or prompt keep the session with `prompt_error`. Client core returns the response. The fixture has the same behavior and test hooks (`fail_next_create`, `creates`, `aborted`). Docs: design section 14 and the protocol README.
- Client core: `Message::ToolResult.details` (the `edit` diff), `SessionView.queue` from `queue_update` events (`QueuedPrompts`).
- Transcript model (`model/transcript.rs`, no GPUI): turns, `Fold` row ("Worked for 2m 10s") for a finished turn, `Group` rows for the tools between texts in a running turn, summary text, latest tool label, durations, `edit` diff lines, `working_since`. Thinking is not selectable text now.
- Views: centered 736 px column, user bubble with clip and "Show full message", assistant markdown with hover row (copy, time), code block with language header and copy, work log rows with expand, thinking row, "Working for" timer, queued cards, prompt card (growing field up to 208 px, model chip, steer or follow-up chips while the agent runs, round send and stop buttons). One function (`render_tool` in `views/session/transcript.rs`) maps a tool name to its row. WI-036 adds the `delegate` arm there. The session header has no title row. Code colors keep the `code_bg` and `inline_code_bg` tokens (they already use the v2 values).
- Draft (`views/draft.rs`): project picker, Local or Worktree, base branch, model ID and thinking level. One request id for each draft. Failure keeps the text. A repair button for `base_not_commit`. `prompt_error` opens the session with the text and the error. The New session dialog is gone. The sidebar calls `open_draft`. `Host::now_ms` (the web host reads the browser clock).
- Tests: model (8 new), server (4 new: idempotent, parallel, `prompt_error`, empty id), wire, client core, GPUI (draft send, failed create, lost answer with the same id, `prompt_error`, edit during request, repair, stop button, work log expand, code copy). The WI-026 copy and focus tests stay.
- `scripts/check-all.sh` passes. `ui/web/build-web.sh release` was run (see below).

### Not done

- The model picker of a session still opens the model dialog (provider, model ID, thinking). Pi has no model list API in Perry yet. The draft has a model ID field and thinking levels.
- The hover row shows "You" and the time in UTC. The transcript data has no sender name and no time zone.
- The intermediate commits of the UI model and views do not build one by one (the model change and the view change are one unit).
- No check by eye in a real window.

### Follow-ups

- A real model list and provider (server call), then a proper model picker in the prompt box.
- Sender names in the transcript (from `session_prompts`) and local time zone for the hover row.
- Measure the user message height to clip exactly.
- The fixture could emit an `edit` tool call with a diff, for GUI checks.
