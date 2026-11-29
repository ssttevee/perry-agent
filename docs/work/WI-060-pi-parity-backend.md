# WI-060: Pi parity backend

- Status: in-progress
- Wave: 15
- Depends on: —
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/fixture`
- Branch: `ssttevee/pi-parity-backend`

## Goal

Give clients the pi features that the TUI has and Perry lacks: commands, compaction, stats, user bash, steer and queue clear, retry abort, HTML export, reload, and the missing events and message types. See `docs/design-v4.md` section 7.1 and sections B and C of `docs/research/pi-1.7-parity.md`.

## Scope

- Make the short isolated pi process of `models` a shared helper (this item owns it). Add the `commands {cwd}` request (`get_commands`) with the same cache rules. REST `GET /workspaces/{ws}/commands?project=`.
- `POST /sessions/{s}/compact {instructions?}`; forward `compaction_start` and `compaction_end`.
- Stats: `get_session_stats` after each settled turn, forwarded as a `stats` session event (`context_percent` is optional: pi can give null); the server keeps the last value in memory; `GET /sessions/{s}/stats`.
- `POST /sessions/{s}/bash {command, exclude_from_context}` and `POST /sessions/{s}/bash/abort`; forward `bash_execution_update`.
- Prompt `delivery: prompt | steer | follow_up` (check what exists); `POST /sessions/{s}/queue/clear` returns the texts.
- Forward `auto_retry_start` and `auto_retry_end`; `POST /sessions/{s}/retry/abort`.
- `POST /sessions/{s}/export` (`export_html` to `/ws/.perry/exports/<session>.html`) and `GET /sessions/{s}/export.html`.
- `POST /sessions/{s}/reload`: restart the idle pi process on the same file; 409 while it runs.
- Forward `extension_error` and `session_info_changed`; make sure that `notify`, `setStatus`, `setWidget`, `setTitle` and `set_editor_text` reach clients as session events.
- Client core: parse `custom` (`customType`, `display`), `compactionSummary`, `branchSummary`, `bashExecution`; keep stats, extension status entries and widgets for each session; calls for all new endpoints.
- This item owns the session event types and the short-process helper. Put new code in new modules; in shared files add only variants, arms and routes (design section 9). Keep new fields additive. UI fixture: answers for all new endpoints and sample events.
- Check each RPC shape in pi 1.7.0 `docs/rpc.md` (see the design for the copy). Never send `set_steering_mode`, `set_follow_up_mode`, `set_auto_compaction` or `set_auto_retry`.

## Acceptance criteria

- Runner tests with the fake pi for each new RPC and event. Server API tests for each endpoint and its rights. Client core tests for the new message types and events.
- A check on the local stack with `strata`: commands list, compact, stats after a turn, `!ls` bash, export download.
- Root and `ui/` pass fmt, clippy and tests.

## Log

### Plan

Codex made this plan (7 commits, in order):

1. `runner`: move the short pi process (start, timeout, check of the response, stop) from `models.rs` to a shared helper `short_pi.rs`. The model query keeps its behavior.
2. `runner`: add the `commands {cwd}` request and `commands_result`. Use `get_commands` in the helper. Cache for 60 s for each cwd. Clear the cache at `sync_config` and `write_layers`.
3. `server`: add `GET /workspaces/{ws}/commands?project=`. It needs the `View` right.
4. `runner`: forward the new pi events. Send `get_session_stats` after `agent_settled` and forward the answer as a `stats` event. Do not block the event reader.
5. `server`: add the endpoints compact, bash, bash/abort, queue/clear, retry/abort, export, export.html, reload and stats. The server keeps the last stats in memory.
6. `client-core`: parse `custom`, `compactionSummary` and `branchSummary`; keep stats, status entries and widgets for each session; add the calls. Update `ui/fixture`.
7. `docs`: final checks, log and design update.

Risks: `PromptBehavior` already exists (do not change its wire shape). The client core already parses `bashExecution`. `get_commands` has no `builtin` source. Reload needs an atomic idle check and restart.

## Follow-ups
