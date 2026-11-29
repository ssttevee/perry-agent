# WI-057: Pi settings backend: schema, effective values, mcp.json

- Status: todo
- Wave: 15
- Depends on: —
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-layers`, `crates/perry-client-core`, `ui/fixture`
- Branch: —

## Goal

Give clients the pi settings schema with Perry annotations, and the layer and merged values for each key, so that WI-058 can build a settings form. Add `mcp.json` to the layers. See `docs/design-v4.md` section 4 and section A of `docs/research/pi-1.7-parity.md`.

## Scope

- Runner request `pi_schemas` → `pi_schemas_result {pi_version, settings, models?}` from the installed pi package files. Old runners answer `unsupported` (WI-053 rule).
- Server: cache the schema for each runner image. REST `GET /workspaces/{ws}/pi/settings-schema` (`View`) → `{pi_version, schema, perry}` with the annotation table (`hidden`, `forced`, `group`, `warning`) in the server. Fill the table from section A of the research note.
- REST `GET /workspaces/{ws}/pi/settings` → for each key the global value, the workspace value and the merged value, with the disclosure rules of section 4 (the config edit right, schema keys only for global values, redaction, no global `mcp.json`). `GET /pi/settings` (instance admins) → the global layer.
- Writes stay on the config file API with `If-Match`. Document the write format (plain JSON, two-space indents, keep unknown keys).
- `perry-layers`: `mcp.json` as a layer file. The merge joins `mcpServers` by server name; the workspace wins. Show it in the config file list.
- A test or a clear comment that the server never sends `set_steering_mode`, `set_follow_up_mode`, `set_auto_compaction` or `set_auto_retry`.
- Client core calls and a cache for each workspace. The UI fixture answers both endpoints with a copy of the real pi 1.7.0 schema (put the file in `ui/fixture/`).
- Do not touch the runner short-process helper (WI-060 owns it). This request reads files only.

## Acceptance criteria

- Runner test with a fake pi package directory. Server API tests for both endpoints and their rights (a member of another workspace, a viewer, an editor), the redaction, and the merged values. `perry-layers` tests for `mcp.json`.
- A check on the local stack: the schema endpoint returns pi 1.7.0's schema.
- Root and `ui/` pass fmt, clippy and tests.

## Log

### Plan

Codex (gpt-6.1-terra, design role) gave this plan. I followed it.

- New modules: runner `daemon/pi_schemas.rs`, server `api/pi_settings.rs`, client-core `pi_settings.rs`, layers `mcp.rs`, fixture `pi_settings.rs`.
- The runner finds the pi package from `pi_bin` (resolve links, search the parents for `schemas/settings.schema.json`). It reads files only.
- The server caches the schema for each runner image (`runner_image` of the workspace). It does not cache errors.
- `merged` uses the same merge code as the generated `settings.json` (`perry_layers::merged_settings_view`), not a shallow merge.
- Redact after the merge, and redact nested names too.
- Old runners answer `unsupported`: the server gives 501.
- Client core: calls, a cache with generation and ticket (like the model cache), and a drop on config writes.

### Review

Codex (gpt-6.1-terra, review role) found one P1 and two P2 findings. All three are fixed.

- P1: the redaction exempted every name that ends in `tokens`, so `accessTokens` was readable. Now only `reserveTokens` and `keepRecentTokens` are exempt. A test covers `accessTokens`.
- P2: `merged` ignored the resource directories (`skills/` and so on). `merged_settings_view` now takes the layer files (names only, except `settings.json`). A test covers it.
- P2: runner errors had absolute package paths, and viewers can read them. The error text has no path now. The runner logs the path. A test covers it.

## Follow-ups
