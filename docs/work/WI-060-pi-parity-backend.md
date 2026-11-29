# WI-060: Pi parity backend

- Status: done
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

### Review

Codex reviewed the diff (`git diff main...HEAD`). Findings and fixes:

- P1, export read followed symbolic links, so a user could expose another file (for example `auth.json`) to a reader. Fixed in `daemon/export_ops.rs`: the runner refuses a link in `.perry`, `.perry/exports` or the file, checks the size on the open file, and has tests for links.
- P1, a slow command (`compact`, `bash`) could reach pi after a later request (an abort or a reload). Fixed: `SessionSupervisor::send_deferred` counts the command as in flight before the worker goes on, and the worker polls the command once, so it is written to pi first. New test: `a_running_bash_blocks_reload_and_abort_bash_reaches_it`.
- P2, `compact` and `bash` could time out at 120 s while pi still ran them. Fixed: the pi command timeout is 30 minutes, and the runner client waits 30 minutes for these two commands.
- P2, a late `get_session_stats` answer of an old process could be published after a restart. Fixed with `process_gen` in the supervisor: the answer is dropped when the process generation changed.

No P3 finding was open. I did not run a second review round.

### Done

What I did (one commit for each step; see `git log`):

- `runner`: `short_pi.rs` (shared short process: `with_session`, `data_of`, `TtlCache`); `models.rs` uses it. New `slash_commands.rs` (`get_commands`, source `builtin` for `builtin:` paths), `stats.rs` (`stats` event), `daemon/export_ops.rs`. New requests `commands`, `read_export` and `reload_session` with `SessionSupervisor::reload`. The supervisor sends `get_session_stats` after each `agent_settled`. `compact` and `bash` run beside the session worker. The fake pi has all new commands (`FAKE_PI_STATS` turns the stats answer on).
- `protocol`: new module `parity.rs` (all new REST and event types). Runner messages `commands`, `commands_result`, `read_export`, `export_result`, `reload_session` are new variants only. The versions are unchanged.
- `server`: new module `api/pi_parity.rs` and the routes in design section 14. `ParityState` keeps the last `stats` event of each session in memory. The trait `RunnerClient` has three new methods with a default body that fails, the pool and the fake have them.
- `client-core`: new module `pi_parity.rs` (`ParityView`, message decoding), `Message::{Custom, CompactionSummary, BranchSummary}`, `SessionView::parity` (kept over an entries reload), `http/parity.rs` and `store/parity.rs` with all calls.
- `ui`: the fixture answers all new endpoints and sends sample events (`stats` after each turn; prompts with `notify` and `retry` send extension and retry events). The UI transcript has plain note rows for the three new message types. WI-061 draws them.
- `docs`: `docs/design.md` (API outline and section 9.5).

Decisions and differences from the work item:

- The prompt already has `behavior: prompt | steer | follow_up` (the work item calls it `delivery`). I did not change it.
- Pi events (`compaction_*`, `auto_retry_*`, `bash_execution_update`, `extension_error`, `session_info_changed` and the fire-and-forget UI requests) already reached clients as raw session events. The runner needed no forwarding change; the client core now decodes them.
- `get_commands` has no `builtin` source. The runner marks commands with a `builtin:` source path as `builtin`.
- `POST .../bash` answers when the command ends. For a long command the UI follows `bash_execution_update` and the `bashExecution` message.
- The server keeps stats in memory only. After a server restart, `GET stats` is empty until the next turn (a replayed event does not fill it).

What I did not do:

- No new migration (`0013` is not needed).
- No live check on the local stack (the orchestrator does it).
- No automatic stats fetch when a session opens. The UI calls `ClientStore::refresh_stats`.

Test results: `scripts/check-all.sh` passes after the merge of main (1143 tests, 0 failed; root and ui: fmt, clippy, tests, wasm check).

### Live check for the orchestrator

On the local stack with the `strata` model, after the merge and a rebuild of server and runner:

1. `GET /api/v1/workspaces/{ws}/commands` and with `?project=`: the list has prompt, skill and extension commands; `mcp` and `llama` have source `builtin`.
2. Send a prompt, then `GET /sessions/{s}/stats`: tokens and cost grow; `context_percent` can be missing.
3. `POST /sessions/{s}/compact` after a few turns: `compaction_start` and `compaction_end` events come, and `get_entries` has a `compaction` entry (client core shows `CompactionSummary`).
4. `POST /sessions/{s}/bash {"command": "ls"}`: the answer has the output; `bash_execution_update` events come; the transcript has a `bashExecution` message. Also test `{"command": "sleep 30"}` with `POST .../bash/abort`.
5. `POST /sessions/{s}/export`, then `GET /sessions/{s}/export.html`: the browser downloads an HTML file. Check that pi really creates `/ws/.perry/exports/<session>.html` (the runner makes the directory at session start).
6. `POST /sessions/{s}/reload` while idle: 200 and a `perry_session_reloaded` event; the next prompt works on the same pi session file. During a run: 409 `busy`.
7. With an old runner image (before this item) the new endpoints answer 501 `runner_outdated`.
8. Queue: send a prompt, then a follow-up while it runs, then `POST .../queue/clear`: the answer has the follow-up text.
9. Check that a custom message (an extension that calls `pi.sendMessage`) arrives as a `custom` message in the transcript, if an extension is at hand.

### Orchestrator live check (2026-11-29, strata iq3_s)

- Commands: `llama` and `mcp` with source `builtin` (no prompts or command extensions are installed).
- Stats after a turn: tokens, `context_percent` 1.42, `context_window` 128000. They grew after more turns.
- `bash` `ls; cat a.txt`: output, exit code 0.
- A prompt, then a follow-up while it ran, then `queue/clear`: the answer had the follow-up text.
- `compact`: 409 `agent_rejected` "Nothing to compact (session too small)" from pi. The full compaction path is not checked live.
- `export` and `export.html`: the HTML file downloaded.
- `reload` while idle: 200; the next prompt worked on the same file ("a.txt contains two lines: alpha and beta.").

## Follow-ups

- WI-061: draw the new message rows, the stats meter, the command menu, the bash row and the extension widgets. The UI note rows in `ui/perry-ui/src/model/transcript.rs` are placeholders.
- Server: `GET stats` could ask pi (`get_session_stats`) when the memory is empty and the process runs.
- Pi cannot cancel a `compact` in RPC. Check whether `abort` stops it (not tested without a real model).
- The stats of a deleted session stay in the server memory until the server restarts (small).
- The runner client waits at most 30 minutes for `compact` and `bash`; the HTTP request of the server has no limit of its own.
