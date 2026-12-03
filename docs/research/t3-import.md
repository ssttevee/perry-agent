# Research: import of T3 Code threads into Perry

Date: 2026-12-01. Perry repository at `9d777e5`. T3 Code source: a local checkout (commit `d3799dfb10`, 2026-11-10). pi: `@earendil-works/pi-coding-agent` 1.7.0, installed in a scratch directory (not global).

## 0. Privacy of this report

- This report holds only structure: table names, column names, JSON keys, record types, counts and sizes.
- It holds no conversation content, no names and no keys.
- I read a copy of the T3 databases in a scratch directory. I opened the copy read-only. I deleted the copy at the end.
- I did not change `~/.t3`, `~/.claude`, `~/.codex` or the T3 repository.
- Checks with pi used a synthetic session file with invented text and a mock model on loopback.

## 1. Summary

- T3 keeps the full history of a thread in `~/.t3/userdata/statev2.sqlite`, in the table `orchestration_v2_projection_turn_items`. This table is the source of truth. It is complete for tool calls, tool results and images. It has no thinking signatures.
- The provider files (`~/.claude/projects`, `~/.codex/sessions`) are not complete. Claude files exist for 137 of 302 Claude provider threads. Codex files exist for 634 of 657. Do not use them.
- T3 has no export feature for a full thread. `t3 thread show --json` gives only the latest messages (text, no tools).
- T3 has all three links that Perry has: delegates (`subagent` threads), forks, and side chats (a fork with `lineage.sideChat`). A fork or a child holds only its own items. The history before the fork point is in the parent thread.
- pi resumes a hand-made session file. I checked this with pi 1.7.0 (section 3.3). pi drops thinking from a foreign model and adds a result for each orphan tool call. A converter can be simple.
- Recommendation: build Level B (real import) in two stages. Stage 1 is the main thread with tool history and attachments. Stage 2 adds delegates, side chats and forks. Level A saves little work, because the cost is in the transport and the server rows, not in the mapping.
- The converter should run on the user machine, because the T3 data is there. It writes a bundle. The server installs the bundle (section 5).

## 2. How T3 stores a thread (question 1)

### 2.1 Which database

| File | Content | Note |
|---|---|---|
| `statev2.sqlite` (2.5 GB, with WAL) | T3 v2 orchestration. Projection tables `orchestration_v2_projection_*`. | The live store. `orchestration_v2_events` has 0 rows. The projection tables are the data. |
| `state.sqlite` (4 MB, WAL empty) | Old v1 store: `projection_threads` (5 rows), `projection_thread_messages` (66 rows). | `orchestration_v2_legacy_imports` (5 rows) shows that T3 imported these into v2. Ignore it. |
| `attachments/` (42 files) | Files of messages. Name: `<attachment id><extension>`. | Rule: `apps/server/src/attachmentStore.ts:150-163`. |

- The schema version is in `effect_sql_migrations` (119 rows). The converter must check it and stop on an unknown version. A newer T3 source exists (`~/.t3/worktrees/t3code/t3-81118d65`, 2026-11-24). It has the same lineage fields at other line numbers. Guess: the schema will change again.

### 2.2 Tables that matter

Counts are from this machine.

| Table | Rows | Key columns | What it holds |
|---|---|---|---|
| `orchestration_v2_projection_threads` | 1070 | `thread_id`, `project_id`, `title`, `default_provider`, `provider_instance_id`, `archived_at`, `deleted_at`, `payload_json` | One row for each thread. JSON has `lineage`, `forkedFrom`, `worktreePath`, `branch`, `modelSelection`, `createdBy`, `creationSource`. |
| `orchestration_v2_projection_runs` | 3164 | `run_id`, `thread_id`, `ordinal`, `provider`, `status` | One row for each user turn. Status: completed 3032, rolled_back 43, cancelled 30, interrupted 29, failed 20, running 10. |
| `orchestration_v2_projection_turn_items` | 120071 | `thread_id`, `run_id`, `ordinal`, `type`, `status`, `payload_json` | The ordered conversation. This is the table to read. |
| `orchestration_v2_projection_messages` | 18034 | `role`, `thread_id`, `run_id`, `payload_json` | User and assistant text. It repeats the text of the turn items. |
| `orchestration_v2_projection_subagents` | 924 | `subagent_id`, `thread_id`, `parent_node_id`, `child_thread_id`, `origin`, `status`, `payload_json` | One row for each delegate: prompt, result, model. |
| `orchestration_v2_projection_provider_threads` | 967 | `provider_thread_id`, `thread_id`, `payload_json` | Link to the provider session (`nativeThreadRef.nativeId`), `forkedFrom`. |
| `orchestration_v2_projection_context_handoffs` and `..._context_transfers` | 83 and 1507 | `type` (`fork`, `provider_handoff`, `merge_back`, `subagent_spawn`), `payload_json` | Context text that T3 gave to a new provider thread or a side chat. |
| `projection_projects` | 22 | `project_id`, `title`, `workspace_root` | The T3 project of a thread (a local path; no git remote). |
| `orchestration_v2_projection_nodes`, `..._checkpoints`, `..._plans`, `..._runtime_requests` | 94163, 4037, 127, 183 | | Internal structure, file checkpoints, plans, approvals. Not needed for the import. |

Contract types: `packages/contracts/src/orchestrationV2.ts`.

- Lineage: lines 152-165 (`relationshipToParent` is `fork` or `subagent`; `sideChat` is an optional flag).
- Turn item union: lines 1618-1845.
- Context transfer types: lines 166-171.

### 2.3 The turn items (the model-visible history)

Item types in this database, with counts. All items have `id`, `runId`, `nodeId`, `ordinal`, `status`, `startedAt`, `completedAt`, `nativeItemRef {driver, nativeId, strength}` and `providerTurnId`.

| `type` | Count | Payload keys that matter |
|---|---|---|
| `user_message` | 2405 | `text`, `attachments[] {id, type, mimeType, name, sizeBytes}`, `context.records[]`, `createdBy`, `inputIntent` |
| `assistant_message` | 14606 | `text`, `phase` (`commentary` or `final_answer`, Codex only) |
| `reasoning` | 33769 | `text`, `title`. No signature. |
| `command_execution` | 54856 | `input` (the command), `output`, `exitCode`, `status`, `toolNonExecutionKind` |
| `dynamic_tool` | 5336 | `toolName`, `input` (object), `output` (object, array or string) |
| `file_change` | 2227 | `fileName`, `oldStr`, `newStr`, `diffStr`, or `changes[] {operation, path}` |
| `web_search`, `file_search` | 1108, 12 | query and result |
| `subagent` | 924 | `childThreadId`, `origin`, `prompt`, `result`, `progress`, `driver` |
| `compaction` | 116 | `beforeTokenCount`, `afterTokenCount`, `driver`. It has no summary text. |
| `handoff` | 4 | `summary`, `strategy`, `fromProviderThreadIds`, `toProviderThreadId` |
| `user_input_request` | 53 | `questionAnswer {answers, questionTextById, attachmentsByQuestionId}` |
| `todo_list`, `notification`, `system_notice`, `approval_request`, `checkpoint`, `run_interrupt_*`, `error` | 127, 1011, 126, 130, 3100, 137, 24 | T3 internal. Not model history, except as noted in section 4. |

Observed facts:

- Tool results are complete in the projection. The largest `command_execution` payload is 1.1 MB and the largest `dynamic_tool` payload is 1.05 MB. Guess: T3 does not cut them. The `outputOmitted` flag in the contract (`orchestrationV2.ts:1695-1696`, `1838-1839`) is for the wire format only. No row in the database stores that flag. Check this again before the work starts.
- Claude image tool results (screenshots) are inline base64: 459 `content[].source.data` blocks in `dynamic_tool` output.
- A user attachment is a record in `attachments[]`. The bytes are in the attachments directory, not in the database.
- Rolled-back runs (43) and queued or cancelled runs are hidden in T3. The converter must skip the items of a run with status `rolled_back`. The index `orchestration_v2_projection_runs_hidden_items_idx` lists the same statuses (`rolled_back`, `queued`, `cancelled`).
- A run with status `running` (10) is a turn in progress. The converter must stop at the last complete turn.
- Order of items: `ordinal` of the thread, then `turn_item_id`. The projection is flat. There is no tree and no "active branch" in the item table. Rollback marks runs, it does not make a tree.

### 2.4 Links between threads

- Counts: 1070 threads. 902 are `subagent`, 25 are `fork` and 143 have no parent. 6 of the forks have `lineage.sideChat = true`. 22 threads have `deleted_at`. 8 have `archived_at`.
- Delegate (subagent): the child thread has `lineage.parentThreadId`, `relationshipToParent = subagent` and `forkedFrom {type: node, nodeId}`. The parent has a `subagent` turn item with `childThreadId`, `prompt` and `result`. The table `orchestration_v2_projection_subagents` has the same data.
  - `origin = app_owned` (754): the agent called the T3 MCP tool `delegate_task`. The parent also has a `dynamic_tool` item for that call.
  - `origin = provider_native` (170): the provider made the subagent (the Claude Task tool or a Codex agent).
  - 291 of the 902 subagent threads have a parent that is itself a subagent. The trees are deeper than one level.
  - A root thread has at most 26 descendant threads in this data.
- Fork: the child thread has `forkedFrom {type: run, threadId, runId}`. The child holds only its own items. I checked this: fork threads have their own items from the first run of the fork. The earlier history is in the parent, up to the run `runId`. `ThreadForkService.ts:55-125` makes the child. `ThreadFork` can fork only from a run in the status completed, waiting, failed, interrupted or cancelled (`ThreadForkService.ts:42-47`).
- Side chat: a fork with `lineage.sideChat = true`. T3 hides it from thread lists (`orchestrationV2.ts:162-165`). The first turn of a side chat gets a context handoff (`ProviderTurnStartService.ts:388-402` and `1599-1640`). T3 holds the context text in `..._context_handoffs`.
- Merge back: a context transfer of type `merge_back`. It is a message to the parent, not a thread link.

### 2.5 Difference for each provider

- T3 normalizes all providers to the same item types. The driver is in `nativeItemRef.driver`. Items: Claude 29431 commands and most `dynamic_tool` items, Codex 23710 commands, opencode 1331.
- Claude: shell calls are `command_execution`. File edits are `file_change` (`oldStr`, `newStr`). `Read`, `ToolSearch`, `Monitor` and MCP calls are `dynamic_tool` with the tool name in `toolName`. Reasoning text is a summary, not the signed block.
- Codex: shell calls are `command_execution`. Patches are `file_change` with `changes[]`. Assistant messages have `phase`. `web_search` items exist.
- opencode: few threads (8). Approvals and `command_execution` only.
- The native files add nothing for pi: pi drops all foreign signatures (section 3.2). They are also not complete (section 1). T3 itself uses the projection when it changes provider: the handoff has messages as text (`ContextHandoffService`, strategies `full_thread_summary` and `fork_delta_summary`). This is a precedent for a lossy conversion.

### 2.6 Size

- Root threads with items: 126. JSON size of the items: 1.7 MB on average, 55.6 MB at most, 208 MB in total.
- Subagent threads with items: 902, 0.4 MB on average, 6.8 MB at most, 373 MB in total.
- Fork threads: 20, 0.5 MB on average, 4.2 MB at most.
- The largest root thread has 4994 items. Its history is far larger than a model context window (section 4.5).

## 3. The pi session file (question 2)

### 3.1 Format

Source: `docs/session-format.md` of the pi package, and `dist/core/session-manager.{d.ts,js}`.

- JSONL, one JSON object per line. Version 3 (`CURRENT_SESSION_VERSION`, `session-manager.js:11`).
- Line 1 is the header: `{"type":"session","version":3,"id","timestamp","cwd","parentSession"?}`. `id` must match `^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$` (`session-manager.js:15-19`).
- Each later line is an entry with `type`, `id`, `parentId` and `timestamp` (ISO). `id` is 8 hex characters and unique (`session-manager.js:21-29`).
- The leaf is the last entry in the file (`_buildIndex`, `session-manager.js:746-756`). A linear history has `parentId` = the id of the line before.
- Entry types:
  - `message` with an `AgentMessage` (below).
  - `model_change {provider, modelId}`, `thinking_level_change`, `session_info {name}`, `label`, `usage`.
  - `compaction {summary, firstKeptEntryId, tokensBefore, details?, systemMessage?}`. `firstKeptEntryId` is required.
  - `branch_summary`, `custom {customType, data}` (state, not model context), `custom_message {customType, content, display, details}` (model context, as a user message), `context_edit`.
- Message roles (`pi-ai/dist/types.d.ts:266-426`):
  - `user`: `content` is a string or an array of `{type:"text",text}` and `{type:"image",data (base64),mimeType}`. Plus `timestamp` (ms).
  - `assistant`: `content` is an array of `text`, `thinking {thinking, thinkingSignature?, redacted?}` and `toolCall {id, name, arguments, thoughtSignature?}`. Required: `api`, `provider`, `model`, `usage {input, output, cacheRead, cacheWrite, totalTokens, cost{input, output, cacheRead, cacheWrite, total}}`, `stopReason` (`stop`, `length`, `toolUse`, `error`, `aborted`), `timestamp`.
  - `toolResult`: `toolCallId`, `toolName`, `content` (text and image blocks), `isError`, `timestamp`.
  - `bashExecution` (the user `!` command): `command`, `output`, `exitCode`, `cancelled`, `truncated`.
  - `system`: prompt sections and tools. A file with no system message is valid ("sessions created before system messages existed").
- File name: `<timestamp with : and . replaced by ->_<session id>.jsonl` in the session directory (`session-manager.js:726`). Perry finds a file by the suffix `_<id>.jsonl` (`crates/perry-runner/src/pi.rs:402-420`). A converted file must follow this name.
- pi skips a line that is not valid JSON (`parseSessionEntries`, `session-manager.js:91-103`). Do not rely on this.
- `header.cwd` must exist on the runner. If not, pi stops with `MissingSessionCwdError` (`session-cwd.js`). The converter must write the cwd that Perry will use (the worktree or chat directory).
- pi starts a file only with `--session <file>` (`crates/perry-runner/src/pi.rs:70-86`; the arguments `--session-dir` and `--session`). This is the path that Perry already uses to resume.

### 3.2 What pi does with the history (read in code)

`pi-ai/dist/api/transform-messages.js`:

- Thinking blocks of an assistant message are dropped when the message has another `provider`, `api` or `model` than the current model (lines 87-104). Signed blocks of the same model stay.
- Text blocks stay. `thoughtSignature` of a tool call is removed for another model (lines 116-119).
- Tool call ids are normalized for the provider API when the model differs (lines 120-126, comment at 58-62).
- Each tool call without a result gets a synthetic result "No result provided" with `isError: true` (lines 147-164 and 210).
- An assistant message with `stopReason` `error` or `aborted` is skipped (lines 178-180).
- Images become a text placeholder for a model with no image input (lines 38-57).

Result for the converter: it does not need to drop thinking or fix tool ids. It must give each assistant message a `provider` and `model` that never equals a real model (for example provider `t3-claudeAgent`, `api` `t3-import`, `model` the T3 model name). Then pi always treats the history as foreign.

### 3.3 Check with pi 1.7.0 (done here)

I wrote a synthetic file with the converter shape and started a real `pi --mode rpc --session <file>` with a mock OpenAI-compatible model (scripts in the scratchpad of this session, not in the repository). Results:

- `get_state` and `get_messages` loaded all entries. `prompt` ran and pi appended its entries to the same file. The first request added a system message (no system message in the file was fine).
- Request to the model, in order: the system prompt, the user text, the assistant message with two tool calls, the tool result, a synthetic "No result provided" for the orphan call, the assistant text, the user message with an `image_url` part, the `custom_message` as a user message, the last assistant text, and the new prompt.
- The thinking block of the foreign assistant message was absent from the request.
- A tool call id with `.`, `:` and `|` became `_` characters (`toolu_ABC.def:1|x` became `toolu_ABC_def_1_x`). The result got the same new id.
- Tool names that pi does not have (`Bash`, `Read`) stayed in the history with no error. The mock does not validate them. Guess: Anthropic and OpenAI accept past tool calls for tools that are not in the current `tools` list. Check with a real model on the `strata` stack before the work item closes. The safe alternative is to map the names (section 4.3).

### 3.4 What a converted file must contain

1. A header with a new session id, a time, and the cwd of the Perry session. `parentSession` for a fork or a side chat.
2. A linear chain of entries with unique 8-hex ids.
3. For each assistant message: the complete usage object (zeros are fine), `stopReason`, `api`, `provider`, `model`.
4. For each tool call: a `toolResult` with the same `toolCallId`. pi fixes a missing one, but write it when T3 has the result.
5. Image blocks as base64 with a valid `mimeType`.
6. One `session_info` entry with the title.
7. One `custom_message` at the start (`display: true`) that says the thread comes from T3, and that paths in old tool calls name the old machine.
8. A pre-made `compaction` entry for a long thread (section 4.5).

## 4. Mapping (question 3)

### 4.1 Session level

| T3 | Perry | Note |
|---|---|---|
| Root thread (no parent, not deleted) | Top-level session (`sessions` row, trigger `manual`) + one pi file in `<ws_root>/sessions` | `docs/design.md:84-93`. `pi_session_id` and `pi_session_file` set in the row. |
| `title`, `createdAt`, `updatedAt` | `title`, `created_at`, `last_activity_at` | `NewSession` has no time fields (`crates/perry-server/src/db/models.rs:257-272`). The import path needs a new insert with times. |
| `modelSelection` | `model` (pi id) | T3 model ids (for example Claude or Codex ids) may have no pi id. The user picks a Perry model; the converter keeps the T3 model in the assistant messages only. |
| `projectId` and `worktreePath`, `branch` | Perry project (user choice), worktree or chat | See section 4.4. |
| `archived_at` | `archived_at` | Option. |
| `deleted_at` | skip | |
| Pending run (`running`), pending approvals, queued messages | dropped | The session is idle after the import. |
| `createdBy`, `creationSource` | `created_by` = the importing user | |

### 4.2 Items to pi entries

| T3 item | pi | Loss |
|---|---|---|
| `user_message` | `user` message. Images as `image` blocks. Non-image files: text with the Perry attachment block (section 4.4). `context.records` (review comments, thread chips, terminal) as text appended to the message. | `inputIntent`, `modelSwitch` |
| `assistant_message` | `assistant` text block | `phase` (commentary or final) is dropped |
| `reasoning` | `thinking` block, no signature. pi drops it for the model. It stays visible in the transcript. | The model does not see it. Same as T3 on a provider switch. |
| `command_execution` | `toolCall bash {command}` + `toolResult` (output, `isError` = status `failed` or exit code not 0) | Exact Claude or Codex tool name |
| `file_change` | `toolCall edit` or `write` when `oldStr` and `newStr` exist. Else `toolCall` named `apply_patch` with `diffStr`. Result text "ok". | Approximation: pi `edit` arguments differ from Claude `Edit`. |
| `dynamic_tool` `Read` | `toolCall read {path}` + result text (output `file.content`) | Line numbers and offsets |
| `dynamic_tool` other (MCP, `ToolSearch`, `Monitor`, ...) | `toolCall` with the original name and arguments + result text. Images in the output become `image` blocks. | The tool is not in pi. The model can call a tool that it does not have. Guess: this causes at most a failed call. |
| `web_search`, `file_search` | `toolCall` with the original name and a text result | |
| `subagent` | `toolCall delegate {task, title}` + `toolResult` with the result text (section 4.3) | `progress` |
| `compaction` | nothing (the source has no summary). Pre-compaction: section 4.5. | |
| `handoff` | `custom_message` with `summary` (it is model context in T3) | |
| `user_input_request` | `toolCall ask_user {questions}` + `toolResult` with the answers | |
| `todo_list`, `notification`, `system_notice`, `approval_request`, `checkpoint`, `run_interrupt_*`, `error` | dropped. A failed run with partial output: an `assistant` message with `stopReason: error` (pi skips it). | UI history of these events |

Tool call ids: use the T3 `nativeItemRef.nativeId` when it exists and is unique in the thread, else a hash of the item id. pi normalizes it for the provider.

Tool output size: cap each result at 50 KB with a note ("output cut by the import, N bytes removed"). pi's own tools cut at this size, so the history looks the same. This keeps a 55 MB thread near 5 to 10 MB. Guess: this is enough. Measure in B1.

### 4.3 Children

Perry rules: `docs/design.md:116-118` and `255-275`. A child session has `parent_session_id`. A child cannot be a parent. `delegate_key` is `<parent_session_id>/<toolCallId>`. A side chat has `fork_entry_id` and its pi file starts as a fork of the parent file (`docs/design-v3.md:51-61`, `docs/design-v4.md:87-137`).

| T3 | Perry | How |
|---|---|---|
| Subagent thread, depth 1 | Delegate session (trigger `delegate`) | The parent file has `toolCall delegate` + `toolResult` (the T3 result). The child has its own pi file from its own items. The row gets `delegate_key` = `<parent>/<toolCallId of that call>`. The state is `idle` (or `stopped`). |
| Subagent thread, depth 2 or more | Delegate of the root session | Perry cannot nest. The intermediate child keeps the `delegate` call and result as text. The deeper thread becomes a delegate of the root, with a title that names its T3 parent. Approximation. 291 of 902 threads are in this case. Ask the user (open question 3). |
| Side chat (fork with `sideChat`) | Side chat (trigger `side_chat`) | pi file = the parent entries up to the fork run + the child items. `fork_entry_id` = the id of the last parent entry in the fork run. The header has `parentSession`. The runner starts the hook with the cursor "fork point" when the side chat has no context message (`docs/design-v4.md:106`), so no hook message is needed. |
| Fork, not side chat | Fork session (top-level, `forked_from`) | Same file layout as a side chat. WI-064 made this path (`crates/perry-server/src/api/fork.rs`). |
| `context_transfers` type `merge_back` | Thread link (`session_links`) or a `custom_message` in the parent | Perry replaced merge back by links (WI-072). Use `custom_message` text. Approximation. |
| Provider-native subagent (Claude Task, Codex agent) | Same as an app-owned subagent | The call in the original history was not `delegate`. The rewrite is harmless. |

Entry ids: the side chat file must use the same entry ids as the parent file for the copied part, so `fork_entry_id` is valid in both. Build the parent file first and copy the lines.

Perry limits that matter: a parent has at most 4 open delegates (`docs/design.md:261`). The import makes finished delegates only, so the limit does not apply. `child_count` is kept by database triggers (`docs/design.md:118`), so the import must insert child rows with the normal insert path (or SQL that fires the triggers).

### 4.4 Project, worktree and attachments

- T3 `workspace_root` and `worktreePath` are paths on the user machine. They do not exist in the Perry workspace. The T3 project has no git remote in the database.
- Proposed rule: the user picks the Perry project (or "chat") for each import. For a project, Perry makes a fresh worktree from `--base-branch` (default: the T3 `branch` if the Perry project has it, else the project default branch). Uncommitted T3 changes are lost. This is the same limit as WI-064.
- The old paths in tool calls stay in the history. The start `custom_message` tells the model about this (section 3.4, item 7).
- User images (`attachments[]` with `type image`): embed as base64 `image` blocks in the user message. Skip an image over 5 MB (the Perry limit for prompt images, WI-062). Replace it with a text note.
- Other user files: upload to the Perry attachment store (`<ws_root>/.perry/attachments/<id>/<name>`, `crates/perry-server/src/api/attachments.rs:1-30`) and put the Perry attachment text block in the message.
- Tool-result images (Claude screenshots): embed as `image` blocks when each is under a limit (guess: 1 MB). Else replace by a text note.
- The attachments directory has 42 files while messages refer to more ids. Missing files become a text note ("file not available").

### 4.5 Context window

- Most big threads do not fit in a model context. A pi session that is over the limit fails the first request or compacts on overflow. Guess: pi recovers with auto-compaction, but I did not check this. Check it in B1.
- Proposed rule: for a thread over a token estimate (guess: 60% of the context window of the chosen model), the converter writes a `compaction` entry. `firstKeptEntryId` is the first entry of the last N tokens. `summary` is a mechanical digest: the first user message, the list of user messages (cut to 200 characters each) and the list of changed files, with a note that the full history is above. pi shows the full history in the transcript and sends only the summary and the kept entries to the model (`session-format.md`, "Context Building").
- The user can run `/compact` (Perry has `POST /sessions/{s}/compact`) to replace the digest by a model summary. This costs one LLM call. Perry does not need to do it at import.

### 4.6 What is lost or approximate

- Thinking signatures and the native provider session. The agent cannot resume the Claude or Codex session. It continues on the transcript.
- Exact tool schemas. Past calls use T3 tool names that pi may not have.
- Running turns, pending approvals, queued messages, scheduled tasks, pull request links, pins, snooze, settle state, guest shares.
- File checkpoints (3100 items) and the rollback history (T3 shows only the kept runs; Perry has no rollback).
- `phase`, `title` of items, per-item timing (`timestamp` is kept at the run level).
- The deep delegate tree (flattened to depth 1).

## 5. Interface and where the conversion runs (question 4)

### 5.1 Facts

- T3 data is on the user machine (`~/.t3`). The Perry server and runner run in Docker (`docs/design.md` section 4). The runner cannot read the host file system.
- T3 has no thread export. `t3 thread show --json` (`apps/server/src/cli/thread.ts:714-766`) gives the latest N messages as text. It has no tool calls.
- The T3 database changes between releases. The converter must read it with a version gate.
- A Perry upload path exists: `POST /workspaces/{ws}/attachments` takes raw bytes and sends 4 MiB chunks to the runner (`crates/perry-server/src/api/attachments.rs:27`). A fork operation exists as a runner request with its own lock rules (`crates/perry-server/src/api/fork.rs`, `crates/perry-runner/src/daemon/fork_ops.rs`). The server limits a prompt body to 32 MB (`crates/perry-server/src/api/mod.rs:95`).

### 5.2 Options

| Option | For | Against |
|---|---|---|
| A. Upload raw T3 rows. The server converts. | Converter in Rust, in the server tests. One client step. | The server knows the T3 schema. 2.5 GB database: the client must still select and dump. Schema changes need a server release. |
| B. A client tool converts to a Perry bundle. The server installs. | The T3 schema lives in a separate tool. The server knows only the bundle and pi. Easy to test with fixtures. The user can look at the bundle before the upload. | A second binary to ship. |
| C. Convert in the runner, upload the SQLite file. | None. | 2.5 GB upload. Reject. |

Recommendation: option B.

### 5.3 Proposed design

Note: section 9 changes the location. The converter is not a Perry crate. It lives in a separate repository.

Tool: a new crate `perry-t3` (library + binary `perry-t3`). Do not make it a subcommand of `perry-server`, because the server image does not hold T3 data. Guess: a subcommand of the `perry` CLI (if the desktop client has one) would be better for users. Check where the CLI lives (`crates/perry-client-core`, `ui/`) in the plan review.

```
perry-t3 list   [--db ~/.t3/userdata/statev2.sqlite] [--project <t3 project>] [--json]
perry-t3 bundle <thread id>... --out <file.tar> [--max-output-kb 50] [--model <pi model id>]
perry-t3 import <thread id>... --server <url> --workspace <ws> (--project <p> | --chat)
                [--base-branch <b>] [--dry-run]
```

- `list` and `bundle` open the database read-only. They copy it with its `-wal` and `-shm` files to a temporary directory first (or use the SQLite backup API), so the live T3 is not touched.
- Bundle format `perry-import-v1` (a tar, not compressed in the file; the transport compresses):
  - `manifest.json`: `format`, `source {app: "t3code", schema_version, exported_at}`, `threads[] {key, title, created_at, updated_at, kind (root, delegate, side_chat, fork), parent_key, parent_tool_call_id, fork_entry_id, session_id, file, model_hint, archived}`, `warnings[]`, counts.
  - `sessions/<key>.jsonl`: finished pi session files (section 3.4). The converter makes the entry ids, so the fork points are known.
  - `attachments/<id>/<name>`: non-image files.
  - Why pi JSONL and not a neutral NDJSON: the server and the runner need no mapping logic. They check the format, the cwd and the paths. A second NDJSON format would need its own converter on the server.
- Server API (new, `Edit` right on the workspace): `POST /workspaces/{ws}/imports?mode=...&project=...&base_branch=...&client_request_id=...` with the bundle as the body, and a new body limit. A 55 MB root thread is the extreme case. Guess: a limit of 256 MB for each bundle, streamed to the runner in 4 MiB chunks like attachments. Answer: `{sessions: [{key, session_id}], warnings}`.
- Runner: a new runner request `import_session` (an old runner answers `unsupported`, as for `fork_session`). It writes each file to `<ws_root>/sessions/<ts>_<id>.jsonl` through a temporary name and a rename. It rewrites `header.cwd` to the final cwd. It checks `inside_session_dir`. It never overwrites a file.
- Server steps, under the parent lock, in the lock order of `side_chats.rs`: make the worktree or chat directory (as `fork.rs` does), insert the root row, then the child rows (`parent_session_id`, `delegate_key`, `fork_entry_id`, `forked_from`), set `pi_session_file`, then send the files. On failure: remove the rows, the worktree and the files (as WI-064).
- Idempotency: `client_request_id` per thread and a source key in a new column or table (`import_source`), so a second run of the same import returns the same sessions or refuses with 409. Guess: a column `sessions.imported_from` (text, unique per workspace) is enough. A migration is needed.
- Start after the import: the status is `stopped` (WI-134). The first read or prompt starts pi with `--session <file>` as for any resumed session.
- UI: no change for B1 (the sessions show in the sidebar and the transcript reads the pi file). A later item can add "Import from T3" in the new session view.
- Level A uses the same `perry-t3 bundle` and the same attachments route. There is no new server code.

### 5.4 Safety

- The bundle holds full transcripts. Tool outputs can hold secrets (for example `.env` content that an agent read). The tool must say this before the upload. A later option can mask common token patterns. Guess: masking is not reliable. Do not promise it.
- The runner must treat the bundle as untrusted: size limits, JSON line limits, no path outside `sessions/` and `.perry/attachments/`, id syntax check (the pi rule in section 3.1).

## 6. Levels, work items, risks, recommendation (question 5)

Sizes use existing items as units: S is like WI-062 or WI-099 (one area, one or two commits). M is like WI-064 (protocol, runner, server and client, about five commits). L is two M items.

### 6.1 Level A: transcript as context

Options, from the cheapest:

- A0, no code: run `t3 thread show --json --messages N` and attach the file to a new Perry session with the existing attachments (WI-071). The agent reads it with `read`. Text only, no tools, no children.
- A1 (S): `perry-t3 bundle --transcript` writes an NDJSON/Markdown transcript with tool calls as one line each (like the side chat context text of `docs/design-v4.md:103`). A script or the new session view attaches it and sends "Continue from this transcript".

Result: the model reads the history as one file. The thread is not a real history in the transcript view. No delegates, no side chats, no tool results as real messages. Cost: S. Risk: low. The model may treat the transcript as instructions (prompt injection in old tool output). Mark it as reference material in the prompt.

### 6.2 Level B: real import

| ID (proposed) | Title | Size | Depends on | Content |
|---|---|---|---|---|
| B1 | `perry-t3` reader and converter (main thread) | M | none | Read the database read-only with the schema gate. Order items, skip rolled-back and running runs. Section 4.2 mapping. Tool output cap. Images and attachments. Pre-compaction. Golden tests with synthetic fixtures (an SQLite fixture builder). A live test, `#[ignore]`, with a real pi (`PERRY_PI_BIN`): load, `get_messages`, one prompt on a mock model. |
| B2 | Import transport and session install | M | B1 | Bundle format v1. Server route, body limit, chunk transfer. Runner `import_session` with file checks. Server rows, migration for `imported_from`, worktree or chat choice, idempotency, cleanup, lock order. Tests: rights, 409 on repeat, runner outdated, failure cleanup. |
| B3 | Children: delegates, side chats, forks | M | B1, B2 | Tree walk with `forkedFrom`, entry-id alignment, `fork_entry_id`, `delegate_key`, depth flattening, `child_count` triggers, archive and delete rules for imported children. Tests with a three-level tree. |
| B4 | CLI `perry-t3 list/bundle/import` | S | B2 | Picker output (title, date, size, children), `--dry-run` report with warnings, progress, token handling (reuse the client-core sign-in if it exists). |
| B5 | Docs and live check | S | B2, B3 | `docs/` section, a check on the local stack with `strata`: import, continue, ask for a fact from a delegate with `read_thread`. Context overflow check (section 4.5). |

Total for B: about four M and one S. B1 and B2 give a useful import (main thread only). B3 adds the children.

### 6.3 Risks

- T3 schema drift (high likelihood). Mitigation: the version gate in `effect_sql_migrations`, fixtures from the real schema, one reader module.
- Tool-name history that pi does not have (medium). Mitigation: map shell, read, edit and write to the pi names. Check other names with a real model (open point in section 3.3).
- Context overflow on the first prompt (medium). Mitigation: the pre-compaction. Check how pi behaves when the history is still too large (guess: it compacts on overflow).
- Size: a 55 MB thread, a 2.5 GB database. Mitigation: output cap, per-thread export, streaming parse of rows (do not load all rows).
- Deep delegate trees (291 of 902 threads). Mitigation: flatten (open question 3).
- The model continues in a different environment (paths, uncommitted files, tools). Mitigation: the start note and a fresh worktree on the same branch. The agent cannot "continue as if nothing happened" in the strict sense. It continues the conversation.
- Secrets in the bundle (section 5.4).
- pi upgrades can change the session format (version 4). The pi package has a migration (`migrateToCurrentVersion`, `session-manager.js:75-85`), so an old file still loads. Write version 3.
- Live T3 writes: the copy of a database with an active WAL can miss the last turn. Mitigation: copy the three files together (as I did), or use the SQLite backup API.

### 6.4 Recommendation

1. Do Level B, in two stages. Stage 1 is B1, B2 and B4 for the main thread. Stage 2 is B3 and B5.
2. Build option B (client converter, bundle of pi files, server installs).
3. Do A0 now, with no code, if the user needs one thread soon. It is a stop-gap and it does not need Perry changes.
4. Skip A1 as a separate item. It shares B1 and costs nearly the same as the main-thread conversion.

## 7. Open questions for the user

1. Which threads? All 126 root threads, or a picker (by project, date or size)? Include archived threads? (Deleted threads are skipped.)
2. Project mapping: does the user pick the Perry project by hand for each import, or should the tool match the T3 project by the name of its folder or its git remote? The worktree: a fresh worktree on the T3 branch (needs the branch in the Perry project) or on the default branch?
3. Delegate depth: is it acceptable that Perry flattens deeper T3 trees to depth 1, with the T3 parent in the title?
4. Tool names: map shell, read, edit and write to the pi names and keep the others as they are (recommended), or keep all T3 names?
5. Long threads: write a mechanical pre-compaction at import (recommended), or leave the first `/compact` to the user?
6. Where should the converter live: a separate `perry-t3` binary (recommended) or a subcommand of an existing Perry CLI? (Answered in section 9: a separate repository.)
7. Secrets: is a warning before the upload enough, or does the user want a mask step for common token patterns?
8. Attachments: is it fine to drop images over 5 MB and files that are missing on disk, with a text note?
9. Do imported sessions keep the original times in the Perry sidebar, or get the time of the import?

## 8. References

Perry:

- `docs/design.md:84-93` (sessions table), `:116-118` (delegate and side chat rows), `:255-275` (delegate and side chat runtime), `:261` (4 open delegates).
- `docs/design-v3.md:51-61` (side chat v1), `docs/design-v4.md:87-137` (side chat v2, cursor at `:106`), `docs/design-v5.md` section 7 (thread links).
- `docs/work/WI-064-fork-from-message.md` (pi facts, fork flow), `WI-062-prompt-images.md` (image limits, body limit), `WI-072-thread-links-read-thread.md`.
- `crates/perry-runner/src/pi.rs:70-86` (pi arguments), `:402-420` (`find_session_file`), `crates/perry-runner/src/daemon/config.rs:174-176` (`session_dir`), `crates/perry-runner/src/daemon/fork_ops.rs`.
- `crates/perry-server/src/api/fork.rs` (lock order, cleanup), `api/attachments.rs:1-30`, `api/mod.rs:95`, `db/models.rs:257-285` (`NewSession`, `UpdateSession`).
- `docker/runner/pi/perry/delegate.ts:28-40` and `:268-279` (the `delegate` tool).

pi 1.7.0 (installed with `npm install --prefix`, scratch directory):

- `node_modules/@earendil-works/pi-coding-agent/docs/session-format.md`.
- `dist/core/session-manager.d.ts` and `.js:11-29, 75-103, 328, 726, 746-756`.
- `dist/core/session-cwd.js`.
- `@earendil-works/pi-ai/dist/types.d.ts:266-426` and `dist/api/transform-messages.js:38-213`.

T3 Code (a local checkout):

- `packages/contracts/src/orchestrationV2.ts:152-171, 1618-1845`.
- `apps/server/src/orchestration-v2/ThreadForkService.ts:42-125`, `ProviderTurnStartService.ts:388-402, 1599-1640`, `ContextHandoffService.ts`.
- `apps/server/src/attachmentStore.ts:150-163`, `packages/contracts/src/chatAttachment.ts:201`.
- `apps/server/src/cli/thread.ts:714-766` (`thread show`).

## 9. Decisions of the user (2026-12-01)

The user accepted the proposed answers of section 7, with one change: question 6.

1. Threads: a picker. Archived threads are hidden by default.
2. Project: the tool matches the T3 project by its git remote. The worktree uses the T3 branch.
3. Delegate depth: Perry flattens deeper trees to depth 1. The title holds the T3 parent.
4. Tool names: map shell, read, edit and write to the pi names. Keep the other names.
5. Long threads: the converter writes a mechanical pre-compaction.
6. Converter: **not in the Perry repository.** Perry stays open source and generic. The T3 converter lives in a separate repository.
7. Secrets: a warning before the upload, and an optional mask step.
8. Attachments: drop images over 5 MB and missing files. Write a text note for each.
9. Times: imported sessions keep the original times.

### 9.1 Effect on the design

The split follows option B of section 5.2. The bundle is the only contract between the two parts.

- **Perry** (this repository) gets a generic session import. It does not know T3.
  - A documented bundle format `perry-import-v1` (section 5.3), in `docs/import-format.md`. Any tool can write it.
  - `manifest.json` gets a field `harness` (now always `"pi"`) and a field `session_format` (for example `"pi-session-v3"`). Perry refuses a harness that it does not support. This keeps non-pi harnesses possible.
  - `source.app` is free text (for example `"t3code"`). Perry shows it, but does not use it.
  - The server route, the runner request `import_session`, the rows, the idempotency column and the cleanup stay as in section 5.3.
  - A fixture bundle in the Perry tests replaces the T3 fixtures.
  - An "Import" action in the new session view uploads a bundle file. It comes with the new client (fabrum), not in the GPUI client.
- **The converter** (`ssttevee/perry-agent-importer-t3`, TypeScript on Bun) reads T3 and writes a bundle.
  - It owns the T3 reader, the schema gate, the mapping of section 4, the pre-compaction, the mask step and the picker.
  - It writes a bundle file. An optional `upload` command sends the bundle to the documented Perry route with a Perry token.
  - Its tests use synthetic T3 fixtures and check the bundle against the schema of `docs/import-format.md`.

### 9.2 Work items after the change

| ID (proposed) | Repository | Title | Size | Depends on |
|---|---|---|---|---|
| I1 | Perry | Import format spec and JSON Schema, fixture bundles | S | none |
| I2 | Perry | Import route, runner `import_session`, rows, idempotency, cleanup (main thread) | M | I1 |
| I3 | Perry | Children in the import: delegates, side chats, forks | M | I2 |
| I4 | converter | T3 reader and converter for the main thread, `list` and `bundle` | M | I1 |
| I5 | converter | Children, picker, mask step, `upload` | M | I3, I4 |
| I6 | both | Docs and a live check on the local stack | S | I3, I5 |

I1 comes first, because both sides use it. After I1, I2 and I4 can run in parallel.

Perry work items: I1 is WI-128, I2 is WI-129, I3 is WI-130. The converter items (I4, I5) are tracked in its own repository.

### 9.3 Repository and language

- Repository: `ssttevee/perry-agent-importer-t3` (decision of the user).
- Language: TypeScript on Bun (decision of the user). The reasons:
  - T3 Code and pi are TypeScript. The converter can use the T3 contract types (`packages/contracts/src/orchestrationV2.ts`) and the pi session types as references, or import them.
  - `bun:sqlite` is built in. The converter can make a consistent copy with `VACUUM INTO` on a read-only connection, so the live T3 database is not touched.
  - The work is mostly JSON mapping. TypeScript is a good fit.
  - `bun build --compile` makes one executable for Linux, macOS and Windows, so the user does not need Bun to run it.
  - The cost: the executable is large (about 50 to 100 MB). This is accepted for a tool that runs one time for each import.
- The converter checks its output against the JSON Schema of `docs/import-format.md` in its tests.
- The time to start: after WI-117, before the fabrum migration (unchanged).

### 9.4 Import of any T3 project (decision of the user)

The import is not only for Perry. The user wants to import any T3 project. First Perry and fabrum, in the workspace "Perry dev". Later other projects, into new workspaces.

- The bundle holds `projects[] {key, name, git_remote, default_branch, t3_project_id}`. Each thread refers to a project key.
- The importer finds the Perry project by the git remote, in the target workspace.
- When no project matches, the importer can make it, with the normal API `POST /workspaces/{ws}/projects` (`git_url`, `default_branch`). This needs the right to change the workspace.
- The importer can also make a new workspace first, with `POST /workspaces`. This needs the right to make workspaces. The import route itself does not make workspaces or projects. It refuses a thread whose project is not in the workspace.
- The picker of the converter groups the threads by T3 project. One run can import several projects into one workspace.
- A T3 project without a git remote cannot be imported in stage 1. The converter shows it, with the reason.
