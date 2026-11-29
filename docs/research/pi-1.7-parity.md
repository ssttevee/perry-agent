# Research: pi 1.7.0 settings, RPC and extension API, compared with Perry

Date: 2026-11-29. Source: the `perry-runner:dev` image, `@earendil-works/pi-coding-agent` **1.7.0** at `/usr/local/lib/node_modules/@earendil-works/pi-coding-agent`. I copied `docs/`, `dist/`, `examples/` and `schemas/` to `<scratchpad>/pi/`. No network access was used. I did not change repo files.

Labels in this report:

- **[fact]**: I read it in the pi docs, the pi `.d.ts`/`.js` files, or the Perry code.
- **[test]**: I ran it in the image (`pi --mode rpc --no-session`, offline).
- **[guess]**: my inference. Check it before you depend on it.

---

## 0. Most important findings

1. **pi ships a JSON Schema for settings.json.** [fact] The file is `schemas/settings.schema.json` in the pi package (JSON Schema draft 2020-12, `$id` `https://pi.dev/schemas/settings.schema.json`, `additionalProperties: true`). It has types, enums (`anyOf` of `const`), `default` and `description` for nearly all keys. The package also has `models.schema.json`, `keybindings.schema.json` and `theme.schema.json`. Perry can render a settings form from this file. Perry does not need to hard-code the list of keys. This is the best way to do "cover as many pi native options as possible".
2. **Perry exposes settings only as raw files.** [fact] The UI (`ui/perry-ui/src/views/settings/config.rs`) is a text editor for the layer files. The server reads only `defaultProvider`, `defaultModel` and `defaultThinkingLevel` (`crates/perry-server/src/layers/mod.rs:136-175`). `perry-layers` passes all other keys through. It forces `defaultProjectTrust: "always"` and joins the resource arrays (`crates/perry-layers/src/merge.rs`).
3. **There is no declarative options schema for extensions in pi.** [fact] Extensions can only register CLI flags (`pi.registerFlag`, type `boolean` or `string`), and they can read any settings key through `pi.getSettings()`. Section D proposes a Perry convention.
4. **Some RPC commands write the shared agent-dir settings.json.** [fact] `set_steering_mode`, `set_follow_up_mode`, `set_auto_compaction` and `set_auto_retry` call `SettingsManager` setters that change `globalSettings` and save `<agentDir>/settings.json` (= `/ws/.agent/settings.json`, which Perry generates). `set_model` and `set_thinking_level` from RPC do **not** persist (no `persist: true`). Perry must not send the four commands, or it must accept the drift (see section B).
5. **There is no RPC for `/tree` navigation, `/reload`, labels or `/login`.** [fact] But an extension **command** gets `ctx.navigateTree()`, `ctx.reload()`, `ctx.fork()`, `ctx.newSession()` and `ctx.switchSession()` in RPC mode (`dist/modes/rpc/rpc-mode.js:247-275`). A small Perry "bridge" extension (like the `delegate` extension) can register commands such as `/perry-tree <id>` and `/perry-reload`. Perry sends them through `prompt`.
6. **An unknown extension flag stops pi.** [fact] `applyExtensionFlagValues` (`dist/core/agent-session-services.js:8-46`) reports `Unknown option: --x` as an `error` diagnostic, and `main.js:837-842` then calls `process.exit(1)`. If Perry passes flags from config, it must pass only flags that a loaded extension registers.
7. **Perry does not support `mcp.json`.** [fact] `perry-layers` puts only `settings.json`, `AGENTS.md`, `models.json`, `SYSTEM.md`, `APPEND_SYSTEM.md` and `auth.json` into `/ws/.agent/` (`crates/perry-layers/src/plan.rs:22`, `lib.rs:9-21`). pi reads user MCP servers from `<agentDir>/mcp.json`. Other agent-dir files that extensions read (for example `presets.json` in the `preset.ts` example, through `getAgentDir()`) also cannot come from a Perry layer.

---

## A. settings.json keys (pi 1.7.0)

Source: `docs/settings.md` and `schemas/settings.schema.json`. [fact]

Scope column:

- **both**: pi reads it from `<agentDir>/settings.json` (Perry global + workspace layers, merged by `perry-layers`) and from the project `.pi/settings.json` (Perry project layer = the repository). Project overrides user.
- **agent-dir only**: pi ignores the key in project settings.

Perry column:

- **R** = Perry server reads the key.
- **F** = Perry forces or rewrites the key.
- **P** = pass-through only (the user can type it in the raw editor; no UI).
- **n/a** = has no effect in RPC mode (TUI only). It is safe to hide it in a Perry form.

### A.1 Model and thinking

| Key | Type | Default | Meaning | Scope | Perry |
|---|---|---|---|---|---|
| `defaultProvider` | string | automatic | Startup provider | both | R (model picker default) |
| `defaultModel` | string | automatic | Startup model id | both | R |
| `defaultThinkingLevel` | `"off"\|"minimal"\|"low"\|"medium"\|"high"\|"xhigh"\|"max"` | `"medium"` | Startup thinking level | both | R |
| `modelThinkingLevels` | object `{ "provider/modelId": level }` | none | Per-model startup thinking level | both | P |
| `thinkingBudgets` | object `{minimal?,low?,medium?,high?: number}` | built-in | Token budgets per level | both | P |
| `enabledModels` | string[] | all | Model patterns for startup selection and cycling (same format as `--models`) | both | P [guess: Perry could use it to filter the model picker] |
| `hideThinkingBlock` | boolean | false | Hide thinking in transcript | both | n/a (TUI) |
| `notices.cacheMisses` | boolean | false | Notice when a response re-bills the prompt cache | both | n/a [guess: TUI notice only] |
| `notices.cacheWarming` | boolean | false | Show the cost of cache warming | both | n/a [guess] |
| `notices.compactionCosts` | boolean | false | Show cost of compactions and branch summaries | both | n/a [guess] |
| `notices.reasoningDrops` | boolean | false | Notice when a provider drops reasoning items | both | n/a [guess] |
| `cacheWarming` | `"off"\|"streaming"\|"idle"` | `"idle"` | Keep provider prompt caches warm (idle: up to 30 min between runs) | agent-dir only | P. Relevant: it costs money while a Perry session is idle. |

### A.2 Interaction

| Key | Type | Default | Meaning | Scope | Perry |
|---|---|---|---|---|---|
| `steeringMode` | `"all"\|"one-at-a-time"` | `"one-at-a-time"` | Delivery of queued steering messages | both | P |
| `followUpMode` | `"all"\|"one-at-a-time"` | `"one-at-a-time"` | Delivery of queued follow-ups | both | P. Perry queues prompts as `followUp` (`daemon/conn.rs:771-797`), so this key changes Perry behavior. |
| `externalEditor` | string | `$VISUAL`/`$EDITOR` | Ctrl+G editor | both | n/a |
| `doubleEscapeAction` | `"tree"\|"fork"\|"none"` | `"tree"` | TUI key action | both | n/a |
| `treeFilterMode` | `"default"\|"no-tools"\|"user-only"\|"labeled-only"\|"all"` | `"default"` | Initial `/tree` filter | both | n/a |
| `defaultProjectTrust` | `"ask"\|"always"\|"never"` | `"ask"` | Fallback project trust | agent-dir only | **F** (always `"always"`) |

### A.3 Tools

| Key | Type | Default | Meaning | Scope | Perry |
|---|---|---|---|---|---|
| `defaultTools` | string[] (`name`, `+name`, `-name`) | `read,bash,edit,write` | Tools on at startup. Built-ins: `read bash powershell edit write grep find ls`, plus `codemode`, `tool_search`, inactive extension tools | both (project `+/-` lists modify user list) | P |
| `codemode.mode` | `"on"\|"only"` | `"on"` | How `codemode` shows tools | both | P |
| `codemode.inlineBudget` | number | 3000 | Token budget for codemode tool declarations | both | P |

### A.4 Sessions, compaction, branch summary

| Key | Type | Default | Meaning | Scope | Perry |
|---|---|---|---|---|---|
| `sessionDir` | string | agent session dir | Session storage. `--session-dir` overrides it | both (read before trust) | P, but the runner always passes `--session-dir`, so the key has no effect [fact: `SessionConfig.session_dir`]. Hide it. |
| `sessionShareDestination` | `"auto"\|"gist"\|"radius"` | `"auto"` | `/share` target | both | n/a (no RPC for `/share`) |
| `compaction.enabled` | boolean | true | Auto compaction | both | P |
| `compaction.reserveTokens` | integer ≥0 | 16384 | Free tokens below which auto compaction starts | both | P |
| `compaction.keepRecentTokens` | integer ≥0 | 20000 | Recent tokens kept without summary | both | P |
| `compaction.modelOverrides` | object `{ "provider/modelId": {reserveTokens?, keepRecentTokens?} }` | none | Per-model values | both | P |
| `branchSummary.reserveTokens` | number | 16384 | Tokens reserved for branch summary | both | P |
| `branchSummary.skipPrompt` | boolean | false | Skip "Summarize branch?" prompt | both | P (only matters if Perry adds tree navigation) |

### A.5 Terminal and display (all TUI)

`theme` (string, `"system"`), `quietStartup` (boolean \| `"header"`, false), `tuiMode` (`"regular"\|"fullscreen"`, `"fullscreen"`), `fullscreenExitOutput` (`"transcript"\|"resume-hint"`), `fullscreenScrollbar` (`"auto"\|"always"\|"hidden"`), `fullscreenCopyOnSelect` (boolean, true), `fullscreenWheelScrollLines` (`"auto"`\|1..100), `editorPaddingX` (0..3), `outputPad` (0\|1, 1), `autocompleteMaxVisible` (3..20, 5), `showHardwareCursor` (boolean), `terminal.showImages` (true), `terminal.imageWidthCells` (60), `terminal.clearOnShrink` (false), `terminal.showTerminalProgress` (false), `terminal.hyperlinks` (boolean\|`"auto"`), `terminal.images` (`"kitty"\|"iterm2"\|"auto"\|false`), `terminal.trueColor` (boolean\|`"auto"`), `markdown.codeBlockIndent` (string, two spaces), `markdown.mermaid` (`"off"\|"final"\|"streaming"`). Scope: both. Perry: **n/a**. Note: a user who runs `pi` in a Perry terminal tab uses the same agent dir [guess], so these keys can still matter there.

Two image keys are **not** TUI-only and affect the model:

| Key | Type | Default | Meaning | Perry |
|---|---|---|---|---|
| `images.autoResize` | boolean | true | Resize images to ≤2000×2000 before the model | P |
| `images.blockImages` | boolean | false | Never send images to models | P |

### A.6 Network and retries

| Key | Type | Default | Meaning | Scope | Perry |
|---|---|---|---|---|---|
| `transport` | `"auto"\|"sse"\|"websocket"\|"websocket-cached"` | `"auto"` | Provider transport | both | P |
| `httpProxy` | string | none | Sets `HTTP_PROXY`/`HTTPS_PROXY` for pi HTTP clients | agent-dir only | P |
| `httpIdleTimeoutMs` | number ≥0 \| `"disabled"` | 300000 | HTTP idle timeout | both | P |
| `websocketConnectTimeoutMs` | number ≥0 \| `"disabled"` | 15000 | WebSocket connect timeout | both | P |
| `retry.enabled` | boolean | true | Agent-level retry | both | P |
| `retry.maxRetries` | number | 3 | Agent retry attempts | both | P |
| `retry.baseDelayMs` | number | 2000 | Backoff base | both | P |
| `retry.maxAgentDelayMs` | number | 60000 | Max agent retry delay | both | P |
| `retry.provider.timeoutMs` | number | `httpIdleTimeoutMs` | Provider request timeout | both | P |
| `retry.provider.maxRetries` | number | 0 | Provider-level retries | both | P |
| `retry.provider.maxRetryDelayMs` | number | 60000 | Max server-requested delay | both | P |
| `retry.maxDelayMs` | number | – | Legacy (deprecated) | both | hide |

### A.7 Shell

| Key | Type | Default | Meaning | Scope | Perry |
|---|---|---|---|---|---|
| `shellPath` | string | platform | Shell for the `bash` tool | both | P |
| `shellCommandPrefix` | string | none | Prefix for each bash command (for example aliases) | both | P |
| `npmCommand` | string[] | `["npm"]` | npm argv for package install | both | P |
| `selfUpdateCommand` | string[] | none | `pi update` command | agent-dir only | n/a (image pins pi) |

### A.8 Resources

| Key | Type | Default | Meaning | Scope | Perry |
|---|---|---|---|---|---|
| `packages` | array of string \| `{source: string, autoload?: boolean, extensions?, skills?, prompts?, themes?: string[]}` | [] | npm/git/local pi packages | both | **F**: joined from global+workspace; relative `source` made absolute |
| `extensions` | string[] (globs, `!pat`, `+path`, `-path`, `builtin:<name>`) | [] | Extension files/dirs. Built-ins `builtin:mcp`, `builtin:llama.cpp`, `builtin:codemode`, `builtin:tool-search` load by default; `-builtin:mcp` disables | both | **F** (joined, plus layer `extensions/` dir) |
| `skills` | string[] | [] | Skill files/dirs | both | **F** (joined, plus layer `skills/` dir) |
| `prompts` | string[] | [] | Prompt-template files/dirs | both | **F** |
| `themes` | string[] | [] | Theme files/dirs | both | **F** (no effect in RPC) |
| `enableSkillCommands` | boolean | true | Register `/skill:name` commands | both | P |

### A.9 Updates, warnings and internal keys

| Key | Type | Default | Meaning | Perry |
|---|---|---|---|---|
| `collapseChangelog` | boolean | false | Short changelog after update | n/a |
| `enableAnalytics` | boolean | false | Opt-in analytics | P (hide or force false) |
| `warnings.anthropicExtraUsage` | boolean | true | Warn about Anthropic paid extra usage | n/a [guess: TUI warning] |
| `lastChangelogVersion`, `extensionChangelogVersions`, `trackingId`, `deviceId` | internal | – | Written by pi | hide |
| `queueMode`, `websockets`, `showCacheMissNotices` | legacy | – | Migrated by pi | hide |

### A.10 Related config files (not settings.json)

| File | Schema | Perry support |
|---|---|---|
| `<agentDir>/models.json` | `schemas/models.schema.json` | yes: workspace file else global file |
| `<agentDir>/mcp.json`, `.pi/mcp.json` | none shipped (format in `docs/mcp.md`: `{mcpServers: {name: {command,args,env,cwd} \| {url,headers,oauth}, + timeout, enabled, exposure, toolExposure, description}}`; supports `${VAR}` in values) | **no** (agent-dir file missing; project `.pi/mcp.json` works from the repo) |
| `<agentDir>/keybindings.json` | `schemas/keybindings.schema.json` | no (TUI only, n/a) |
| `<agentDir>/SYSTEM.md`, `APPEND_SYSTEM.md`, `AGENTS.md` | – | yes |
| `<agentDir>/auth.json` | – | yes (generated from secrets; OAuth entries kept) |

**Form proposal for (1)** [guess]: Load `settings.schema.json` from the runner image (or vendor it into the repo per pinned pi version). Render it with a curated allow-list of "RPC-relevant" groups (A.1 without notices, A.2 queue modes, A.3, A.4 compaction, A.5 image keys, A.6, A.7 shell keys, A.8 `enableSkillCommands`). Keep the raw editor as an "Advanced" view, because unknown keys must survive (extensions use them, see D). Show the merged value and the layer that sets it (global / workspace / project).

---

## B. RPC commands and events (pi 1.7.0)

Source: `dist/modes/rpc/rpc-types.d.ts`, `dist/modes/rpc/rpc-mode.js`, `docs/rpc*.md`, `docs/json.md`. All commands take an optional `id: string`. A response is `{id?, type:"response", command, success:true, data?}` or `{…, success:false, error}`. [fact]

Perry column: **S** = server sends it (`crates/perry-server/src/api/sessions.rs`). **R** = runner sends it itself (`crates/perry-runner/src`). **–** = not used. The runner forwards any raw command (`ServerToRunner::Rpc`), so a new command needs only a server endpoint. The runner already knows `abort`, `abort_retry`, `abort_bash` and `clear_queue` (they do not start a stopped process), and `new_session`, `switch_session`, `fork`, `clone` (it records the new session file after them) (`supervisor.rs:100-102, 434-456`). [fact]

### B.1 Commands

| Command | Params | Result `data` | Perry |
|---|---|---|---|
| `prompt` | `message: string`, `images?: ImageContent[]`, `streamingBehavior?: "steer"\|"followUp"` | `{disposition: "started"\|"queued"\|"handled"}` | S (runner adds `followUp` when busy). UI does not send images yet (backlog). |
| `steer` | `message`, `images?` | `{disposition: "queued"\|"handled"}` | – (Perry uses `prompt` + `streamingBehavior`) |
| `follow_up` | `message`, `images?` | `{disposition}` | – (same) |
| `abort` | – | – | S, R |
| `clear_queue` | – | `{steering: string[], followUp: string[]}` | R only (known in supervisor); no endpoint |
| `new_session` | `parentSession?: string` | `{cancelled: boolean}` | – (Perry starts new processes instead) |
| `get_state` | – | `RpcSessionState {model?, thinkingLevel, isStreaming, isCompacting, steeringMode, followUpMode, sessionFile?, sessionId, sessionName?, autoCompactionEnabled, messageCount, pendingMessageCount}` | R |
| `get_messages` | – | `{messages: AgentMessage[]}` (active branch, after compaction) | – |
| `set_model` | `provider`, `modelId` | `Model` | S (does not persist) |
| `cycle_model` | – | `{model, thinkingLevel, isScoped} \| null` | – |
| `get_available_models` | – | `{models: Model[]}` | R (model list) |
| `set_thinking_level` | `level: ThinkingLevel` | – | S (does not persist) |
| `cycle_thinking_level` | – | `{level} \| null` | – |
| `get_available_thinking_levels` | – | `{levels: ThinkingLevel[]}` | R |
| `set_steering_mode` | `mode: "all"\|"one-at-a-time"` | – | – **writes `<agentDir>/settings.json`** |
| `set_follow_up_mode` | `mode` | – | – **writes settings.json** |
| `compact` | `customInstructions?: string` | `CompactionResult {summary, firstKeptEntryId, tokensBefore, estimatedTokensAfter, usage?, details}` | – |
| `set_auto_compaction` | `enabled: boolean` | – | – **writes settings.json** |
| `set_auto_retry` | `enabled: boolean` | – | – **writes settings.json** |
| `abort_retry` | – | – | R only |
| `bash` | `command: string`, `excludeFromContext?: boolean` | `BashResult {output, exitCode, cancelled, truncated, fullOutputPath?, fullOutputError?}`; streams `bash_execution_update` with the command `id` | – (UI renders `bashExecution` messages only) |
| `abort_bash` | – | – | R only |
| `get_session_stats` | – | `SessionStats {sessionFile?, sessionId, userMessages, assistantMessages, toolCalls, toolResults, totalMessages, tokens{input,output,cacheRead,cacheWrite,total}, cost, contextUsage?{tokens\|null, contextWindow, percent\|null}}` | – |
| `export_html` | `outputPath?: string` | `{path}` | – |
| `switch_session` | `sessionPath` | `{cancelled}` | R only (known) |
| `fork` | `entryId` | `{text, cancelled}` | R only (known) |
| `clone` | – | `{cancelled}` | R only (known) |
| `get_fork_messages` | – | `{messages: {entryId, text}[]}` | – |
| `get_entries` | `since?: string` | `{entries: SessionEntry[], leafId: string\|null}` (all branches, append order) | S (transcript load) |
| `get_tree` | – | `{tree: SessionTreeNode[] ({entry, children, label?, labelTimestamp?}), leafId}` | – |
| `get_last_assistant_text` | – | `{text: string\|null}` | – |
| `set_session_name` | `name` | – | – |
| `get_commands` | – | `{commands: RpcSlashCommand[]}` = `{name, description?, source: "extension"\|"prompt"\|"skill", sourceInfo: {path, source, scope: "user"\|"project"\|"temporary", origin: "top-level"\|"package", baseDir?}}` | – |
| `extension_ui_response` | `id` + one of `value: string` / `confirmed: boolean` / `cancelled: true` | no response | S/R |

There are no RPC commands for: tree navigation in place (`/tree`), labels, `/reload`, `/login`/`/logout`, `/share`, `/import`, `/export` to JSONL, `/trust`, `/mcp` management (except through the `/mcp` extension command), themes. [fact]

[test] `get_commands` in the image (no project, delegate extension loaded) returns the built-in extension commands `llama` ("Manage llama.cpp router models", `sourceInfo.path: "builtin:llama.cpp"`) and `mcp` (`builtin:mcp`). Perry must filter or handle them. [guess] Parts of them use `ctx.ui.select/input/notify`, which work in RPC, but some views can need `ctx.ui.custom()`, which returns `undefined` in RPC.

Note on `get_entries`: it returns abandoned branches too. Perry's transcript (`crates/perry-client-core/src/session.rs`) does not follow `parentId`/`leafId`. [fact] After any tree navigation (by an extension or a future Perry feature), the Perry transcript would mix branches.

### B.2 Events on stdout

`AgentSessionEvent` (`dist/core/agent-session.d.ts:49-111`) plus RPC-only records. [fact] Events can carry `parentToolCallId` (codemode nested calls). [fact: `WithParentToolCallId`]

| Event | Fields | Perry |
|---|---|---|
| `agent_start` | – | client-core |
| `agent_end` | `messages`, `willRetry` | client-core |
| `agent_settled` | `aborted` | runner (busy state) |
| `turn_start` / `turn_end` | `turn_end`: `message`, `toolResults` | client-core (ignored) |
| `message_start` / `message_end` | `message` | client-core |
| `message_update` | `usage`, `assistantMessageEvent` (`text_*`, `thinking_*`, `toolcall_*`, `done`, `error`) | client-core |
| `tool_execution_start/update/end` | `toolCallId`, `toolName`, `args`, `partialResult` / `result`, `isError`, `durationMs?` | client-core |
| `queue_update` | `steering`, `followUp` | client-core, runner |
| `entry_appended` | `entry` (from `pi.appendEntry`) | – |
| `session_info_changed` | `name?` | – |
| `thinking_level_changed` | `level` | – |
| `compaction_start` | `reason: "manual"\|"threshold"\|"overflow"` | – |
| `compaction_end` | `reason`, `result?`, `aborted`, `willRetry`, `errorMessage?` | – |
| `auto_retry_start` | `attempt`, `maxAttempts`, `delayMs`, `errorMessage` | – |
| `auto_retry_end` | `success`, `attempt`, `finalError?` | – |
| `summarization_retry_scheduled` | `attempt`, `maxAttempts`, `delayMs`, `errorMessage` | – |
| `summarization_retry_attempt_start` | `source: "compaction"`, `reason` \| `source: "branchSummary"` | – |
| `summarization_retry_finished` | – | – |
| `bash_execution_update` (RPC only) | `id?`, `delta` | – |
| `extension_error` (RPC only) | `extensionPath`, `event`, `error` | – |
| `extension_ui_request` | see D.3 | dialogs yes; fire-and-forget no |

Message roles in `AgentMessage` (`docs/message-types.md`): `user`, `assistant`, `toolResult`, `bashExecution`, `custom`, `branchSummary`, `compactionSummary` (+ `system`). Perry renders `user`, `assistant`, `toolResult`, `bashExecution` (`session.rs:78-135`). [fact] It does not render `custom` (extension `pi.sendMessage` messages with `display`), `branchSummary` or `compactionSummary`. Session entry types (`docs/session-format.md`): `message`, `model_change`, `thinking_level_change`, `usage`, `compaction`, `context_edit`, `branch_summary`, `custom`, `custom_message`, `label`, `session_info`. Perry reads only `message` entries.

---

## C. TUI features that Perry lacks

Difficulty is my estimate [guess]: **S** = small (one endpoint + simple UI), **M** = medium, **L** = large.

| pi feature (TUI) | pi support in RPC | Perry today | Estimate and notes |
|---|---|---|---|
| Slash-command menu for extension commands, prompt templates (`/name args`) and skills (`/skill:name args`) | `get_commands`; run with `prompt` (pi expands templates and skills; extension commands run at once, also while streaming) | Text is passed through, so typing `/review x` already works [guess, not tested]. No menu, no discovery. | **S–M**: endpoint that calls `get_commands` (runner already forwards raw RPC), autocomplete in the prompt box. `get_commands` has no `argument-hint`; read template frontmatter from `sourceInfo.path` if needed. Hide or flag `builtin:` commands. Refresh after a layer change or reload. |
| `/compact [instructions]` | `compact` + `compaction_start/end` events | none | **S**: button/command + show the compaction events and a `compactionSummary` row. |
| Auto-compaction status, retry status | events `compaction_*`, `auto_retry_*`, `summarization_retry_*` | ignored | **S**: status line in the session view. |
| `/session` (stats, cost, context use) and footer context % | `get_session_stats`, `message_update.usage` | none | **S**: poll after `agent_settled`; show tokens, cost, `contextUsage.percent`. |
| `/model`, `/thinking` | `set_model`, `set_thinking_level`, `get_available_*` | done | – |
| `/scoped-models`, Ctrl+P cycling | `enabledModels` setting, `cycle_model` | none | **S** via settings form (filter picker). |
| `/name` | `set_session_name`, `session_info_changed` | Perry has its own titles | **S**: optional sync both ways. |
| `/copy` | `get_last_assistant_text` | none | **S** (client-side copy also works). |
| `/export [path]` (HTML) | `export_html {outputPath}` → file in container | none | **S–M**: export into the session cwd or a temp dir, then serve through the files API as a download. JSONL export: the session file is already on disk (`pi_session_file`). |
| `/share` (gist/Radius) | none | none | skip (needs gh/Radius auth) |
| `/fork` (new session from an earlier user message) | `get_fork_messages`, `fork {entryId}` (in-process switch) | Perry has side chats (runner `--fork`) | **M**: Perry should make a new Perry session with `--fork <file>` and then `fork`, or use an in-place `fork` and map the new session file. The supervisor already records the new file after `fork`. The Perry session model (one Perry session = one pi file) needs a decision. |
| `/clone` | `clone` | none | **M** (same model question). |
| `/tree` (move in the same file, optional branch summary, labels) | `get_tree` only; **no** navigate command | none | **M–L**: needs a bridge extension command that calls `ctx.navigateTree(targetId, {summarize, customInstructions, replaceInstructions, label})`, a tree view, and a transcript that follows `leafId`. |
| Edit and resend an earlier user message (TUI: `/tree` → select user message → edit) | same as `/tree` or `/fork` (`fork` returns the message `text`) | none | **M**: easiest as "fork from here" with the text prefilled. |
| Labels / bookmarks | `pi.setLabel` (extension only); `get_tree` returns `label` | none | **S** with the bridge extension. |
| `/new`, `/resume` | `new_session`, `switch_session` | Perry manages sessions | not needed |
| `/reload` | none in RPC; `ctx.reload()` in an extension command | Design: live sessions get layer changes "after /reload or a restart" | **S** with bridge extension (`/perry-reload`), or restart the process (Perry already can). |
| `!cmd` / `!!cmd` (user bash, with or without context) | `bash {command, excludeFromContext}`, `abort_bash`, `bash_execution_update` | renders `bashExecution` messages; cannot send | **S–M**: parse `!`/`!!` in the prompt box, call `bash`, stream `bash_execution_update`. [guess] A `prompt` text that starts with `!` is not run as bash in RPC; the TUI does that parse. |
| Image input (paste/drag) | `prompt.images: ImageContent[]` | REST API has `images`; UI does not | **S–M** (UI only). Respect `images.blockImages`. |
| Steering vs follow-up choice, queue edit | `streamingBehavior`, `clear_queue`, `queue_update` | follow-up only; queue shown | **S**: "steer" action and "clear queue / restore text" (`clear_queue` returns texts). |
| Retry after error | `set_auto_retry`, `abort_retry`, `auto_retry_*` | abort_retry known in runner | **S** for an "abort retry" button; do not send `set_auto_retry` (writes settings.json). |
| Skills | loaded through `skills` setting/packages; `/skill:name` | layers support skills | menu via `get_commands` |
| Prompt templates | `prompts` setting; `/name` | layers support prompts | menu via `get_commands` |
| MCP servers (`/mcp`, `mcp.json`) | `builtin:mcp` extension; `/mcp` command via `prompt` | no `mcp.json` in the agent dir | **S** for layers: add `mcp.json` to `SINGLE_FILES` or merge global+workspace `mcpServers` [guess: merge by server name like pi does for project over user]. Use `${VAR}` with Perry secrets as env. |
| `/login`, `/logout` (OAuth subscriptions) | none in RPC | API keys through secrets | **S**: document `pi auth login <provider>` in a Perry terminal tab; it writes `/ws/.agent/auth.json`, and the runner keeps entries it does not own [fact: design §10]. `pi auth login` needs an interactive terminal [fact]. |
| `/trust` | – | forced `"always"` | not needed |
| `/settings` | – | raw editor | see A (schema form) |
| `/hotkeys`, `/changelog`, `/quit`, themes, keybindings | TUI only | – | not needed |
| Extension widgets/status/notify/title | `extension_ui_request` fire-and-forget | dialogs only; `notify`/`setStatus` dropped (`ui/perry-ui/src/model/dialog.rs` tests) | **S–M**: toast for `notify`, status chips for `setStatus`, text block for `setWidget`, ignore `setTitle` or use as tab title, `set_editor_text` fills the prompt box. |
| Extension custom messages (`pi.sendMessage`, `display: true`) | `message_*` events with role `custom` | not rendered | **S**: render `content` as markdown with `customType` label. |
| Extension errors | `extension_error` event | dropped | **S**: show in session view. |

---

## D. Extension API for UI and configuration

Source: `dist/core/extensions/types.d.ts`, `docs/extensions.md`, `docs/rpc-extension-ui.md`, `dist/modes/rpc/rpc-mode.js`. [fact]

### D.1 Registration API (exact signatures)

```ts
registerCommand(name: string, options: Omit<RegisteredCommand, "name" | "sourceInfo">): void;
interface RegisteredCommand {
    name: string;
    sourceInfo: SourceInfo;
    description?: string;
    getArgumentCompletions?: (argumentPrefix: string) => AutocompleteItem[] | null | Promise<AutocompleteItem[] | null>;
    handler: (args: string, ctx: ExtensionCommandContext) => Promise<void>;
}

registerFlag(name: string, options: {
    description?: string;
    type: "boolean";
    default?: boolean;
} | {
    description?: string;
    type: "string";
    default?: string;
}): void;
getFlag(name: string): boolean | string | undefined;
interface ExtensionFlag { name: string; description?: string; type: "boolean" | "string"; default?: boolean | string; extensionPath: string; }

registerShortcut(shortcut: KeyId, options: { description?: string; handler: (ctx: ExtensionContext) => Promise<void> | void; }): void;
getSettings(): Settings;       // copy of merged global+project settings, with overrides
getCommands(): SlashCommandInfo[];
getAllTools(): ToolInfo[];     // parameter schema, guidelines, exposure, sourceInfo
setLabel(entryId: string, label: string | undefined): void;
setSessionName(name: string): void;
appendEntry<T = unknown>(customType: string, data?: T): void;
sendMessage<T>(message: Pick<CustomMessage<T>, "customType" | "content" | "display" | "details">,
               options?: { triggerTurn?: boolean; deliverAs?: "steer" | "followUp" | "nextTurn" }): void;
sendUserMessage(content: string | (TextContent | ImageContent)[],
               options?: { deliverAs?: "steer" | "followUp"; expandPromptTemplates?: boolean }): void;
```

`ExtensionCommandContext` (only in command handlers; all work in RPC mode):

```ts
waitForIdle(): Promise<void>;
newSession(options?: { parentSession?: string; setup?: (sm: SessionManager) => Promise<void>; withSession?: (ctx: ReplacedSessionContext) => Promise<void>; }): Promise<{ cancelled: boolean }>;
fork(entryId: string, options?: { position?: "before" | "at"; withSession?: ... }): Promise<{ cancelled: boolean }>;
navigateTree(targetId: string, options?: { summarize?: boolean; customInstructions?: string; replaceInstructions?: boolean; label?: string; }): Promise<{ cancelled: boolean }>;
switchSession(sessionPath: string, options?: { withSession?: ... }): Promise<{ cancelled: boolean }>;
reload(): Promise<void>;
```

`navigateTree` rejects while the agent runs, while compaction runs, or with `summarize` and no model. [fact]

How flags get values: pi parses unknown long options (`--name` or `--name value`) and gives them to the extension with that registered flag. A boolean flag is `true` when present. An unknown flag is an `error` diagnostic and pi exits with code 1. [fact] Flags are fixed per process. So in Perry they are per-session-start options, not live settings.

How to list flags: there is no RPC and no `ExtensionAPI` method. Two ways exist: [fact]

- `pi --help` prints a section `Extension CLI Flags:` with lines `  --<name>[ <value>]` padded to 30 columns, then the description (or `Registered by <extensionPath>`) (`dist/cli/args.js:309-318`). It loads extensions from the agent dir and cwd.
- The SDK: `DefaultResourceLoader` → `getExtensions().extensions[].flags: Map<string, ExtensionFlag>` (also `commands`, `shortcuts`, `tools`, `sourceInfo`). `main.js:804-806` does exactly this for `--help`.

### D.2 Settings for extensions

- There is **no declarative schema** for extension options in pi 1.7.0. [fact] The `package.json` `pi` key knows only `extensions`, `skills`, `prompts`, `themes`, `image`, `video`, `changelogPath` (`docs/packages.md`).
- `settings.json` allows extra keys (`additionalProperties: true`), and `pi.getSettings()` returns them merged (global then project, deep merge). [fact] So an extension can read its own key, for example `settings["my-ext"]`.
- Examples in the pi package use other patterns: CLI flags (`ssh.ts`: `pi.registerFlag("ssh", {type:"string"})`; `preset.ts`, `plan-mode`), and own JSON files in `getAgentDir()` and `<cwd>/.pi/` (`preset.ts` reads `presets.json`). [fact]

### D.3 Extension UI in RPC mode

`extension_ui_request` (stdout), all with `type: "extension_ui_request"`, `id: string`: [fact]

| method | fields | answer |
|---|---|---|
| `select` | `title`, `options: string[]`, `timeout?` | `{value}` or `{cancelled:true}` |
| `confirm` | `title`, `message`, `timeout?` | `{confirmed}` or `{cancelled:true}` |
| `input` | `title`, `placeholder?`, `timeout?` | `{value}` or `{cancelled:true}` |
| `editor` | `title`, `prefill?` (no timeout) | `{value}` or `{cancelled:true}` |
| `notify` | `message`, `notifyType?: "info"\|"warning"\|"error"` | none |
| `setStatus` | `statusKey`, `statusText: string\|undefined` | none |
| `setWidget` | `widgetKey`, `widgetLines: string[]\|undefined`, `widgetPlacement?: "aboveEditor"\|"belowEditor"` | none (component factories are dropped) |
| `setTitle` | `title` | none |
| `set_editor_text` | `text` | none (`pasteToEditor` also maps here) |

The TS-side calls are `ctx.ui.select(title, options, opts?)`, `confirm(title, message, opts?)`, `input(title, placeholder?, opts?)`, `editor(title, prefill?)`, `notify(message, type?)`, `setStatus(key, text)`, `setWidget(key, string[] | factory | undefined, {placement?})`, `setTitle(title)`, `setEditorText(text)`. `opts` = `{signal?: AbortSignal, timeout?: number}`. In RPC, `custom()` returns `undefined`; `getEditorText()` returns `""`; `setTheme()` fails; `setFooter/Header/WorkingMessage/EditorComponent/addAutocompleteProvider` are no-ops; `ctx.mode === "rpc"`, `ctx.hasUI === true`. [fact]

Perry: dialogs work (`select`, `confirm`, `input`, `editor`). The client drops `notify`, `setStatus`, `setWidget`, `setTitle` and `set_editor_text` (`ui/perry-ui/src/model/dialog.rs`). The design (§9.4) says they go to clients as events. [fact]

### D.4 Proposal: dynamic options for third-party extensions

There is nothing to read from pi, so Perry needs its own convention. My recommendation, in order: [guess]

1. **Perry convention in the extension `package.json`: a JSON Schema for a settings key.** Example:

   ```json
   {
     "name": "pi-foo",
     "pi": { "extensions": ["./index.ts"] },
     "perry": {
       "settings": { "key": "foo", "schema": "./settings.schema.json" },
       "flags": { "plan": { "title": "Start in plan mode" } }
     }
   }
   ```

   - The extension reads `pi.getSettings().foo`. This works in plain pi too, so it is not Perry-only. The values live in the normal `settings.json` of a layer (global, workspace or project), so Perry's merge and pi's project override work with no new code.
   - Perry renders the schema with the same form renderer as the pi `settings.schema.json` (one renderer for both).
   - The runner finds packages from the merged `packages`/`extensions` entries. npm packages live in `/ws/.agent/npm/node_modules/<name>`, git packages in `/ws/.agent/git/<host>/<path>`, project ones under `<cwd>/.pi/npm|git` (section E).
2. **Flags from introspection.** For any extension (also ones without the convention), the runner runs a small Node script with the SDK in the workspace cwd: `new DefaultResourceLoader({cwd, agentDir})` (`DefaultResourceLoaderOptions` has `cwd: string; agentDir: string; settingsManager?; additionalExtensionPaths?: string[]; ...` [fact]), `await loader.reload()`, `loader.getExtensions()` [guess: project-trust handling may need a `settingsManager`; not tested], then returns `{path, sourceInfo, flags[], commands[], tools[]}` as JSON. This gives typed flags (`boolean` → checkbox, `string` → text field), descriptions and defaults. Parsing `pi --help` is a fallback; it has no type for booleans with no default other than the missing ` <value>` suffix. Perry stores flag values per workspace/project or per session start, passes only flags that the current extension list registers (else pi exits 1), and shows that a change applies to new sessions only.
3. **A Perry bridge extension** (like `docker/runner/pi/delegate/`) for the runtime actions that RPC lacks: `/perry-tree <entryId> [--summarize]`, `/perry-label <entryId> <label>`, `/perry-reload`. It cannot list other extensions' flags (no API), so it does not replace item 2.

---

## E. Packages: install and location

[fact] (`docs/packages.md`, `docs/cli.md`, `dist/core/package-manager.js:1900-1990`)

- Sources: `npm:@scope/name@ver`, `git:github.com/user/repo@ref`, an `https://` git URL, or a local path (loaded in place, not copied). Versioned npm specs and git tags/commits are pinned.
- CLI: `pi install <source> [-l]`, `pi remove|uninstall <source> [-l]`, `pi list`, `pi update --extensions | <source>`, `pi config [-l]` (TUI to enable resources). Without `-l` they write `<agentDir>/settings.json`; with `-l` they write `.pi/settings.json`.
- Settings form: `packages: (string | {source, autoload?, extensions?, skills?, prompts?, themes?})[]`. Filters accept globs, `!pattern`, `+path`, `-path`; `[]` loads none of a type. A project entry replaces a user entry for the same package; with `autoload: false` it is a filter delta. Identity: npm by name, git by URL without ref, local by absolute path.
- Install happens at startup and on `/reload` when a configured package is missing. If install fails (for example no network), pi warns, skips the package and retries next start. `PI_OFFLINE=1`/`--offline` skips network work. `-e <source>` caches to `<agentDir>/tmp/extensions/`.
- Install locations:
  - user npm: `<agentDir>/npm/node_modules/<name>` (Perry: `/ws/.agent/npm/node_modules/<name>`)
  - user git: `<agentDir>/git/<host>/<path>`
  - project npm/git: `<cwd>/.pi/npm/node_modules/<name>`, `<cwd>/.pi/git/<host>/<path>`
  - `npmCommand` setting changes the npm argv.
- Package layout: conventional dirs `extensions/`, `skills/`, `prompts/`, `themes/`, or a `pi` manifest in `package.json`. Host packages (`@earendil-works/pi-ai`, `pi-agent-core`, `pi-coding-agent`, `pi-tui`, `typebox`) must be `peerDependencies: "*"`.
- Extension discovery without packages: `<agentDir>/extensions/*.ts|*.js`, `*/index.ts|js`, `*/package.json` with `pi.extensions`; project `.pi/extensions/` (after trust).

Perry today [fact]: the layer `settings.json` `packages` entries go through, with relative local `source` made absolute (`merge.rs`). So `npm:`/`git:` packages already install into `/ws/.agent/npm|git` at the first pi start in a workspace [guess: needs network from the runner; first session start is slow; the install is shared by all sessions of the workspace]. Perry has no "install package" UI; a user can add an entry in the raw editor or run `pi install` in a terminal (that edits the generated `/ws/.agent/settings.json`, which Perry overwrites on the next layer sync [guess]).

**Suggestion** [guess]: a Packages page in Perry settings that edits `packages` in the global/workspace layer (string or object form), shows the installed version from the package dir, and shows the resource list from the introspection script (D.4 item 2). Do not use `pi install` for Perry-managed scopes.

---

## Files

- pi copy: `<scratchpad>/pi/docs`, `<scratchpad>/pi/schemas`, `<scratchpad>/pi/dist`, `<scratchpad>/pi/examples`.
- Perry code read: `crates/perry-layers/src/{lib.rs,merge.rs,plan.rs}`, `crates/perry-server/src/layers/mod.rs`, `crates/perry-server/src/api/{mod.rs,sessions.rs}`, `crates/perry-runner/src/{supervisor.rs,commands.rs,backend.rs,daemon/conn.rs}`, `crates/perry-client-core/src/session.rs`, `ui/perry-ui/src/model/dialog.rs`, `ui/perry-ui/src/views/settings/config.rs`, `docker/runner/Dockerfile`, `docs/design.md` §9.4, §10.
