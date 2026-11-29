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

### Done

What I did:

- Runner `pi_schemas` → `pi_schemas_result {pi_version, settings, models?}` (`daemon/pi_schemas.rs`). It reads files only. `RunnerClient::pi_schemas` is in the server trait, the fake runner and the pool adapter. I did not change `PROTOCOL_VERSION` or `RUNNER_PROTOCOL_VERSION`, and I did not touch the short process helper.
- Server `api/pi_settings.rs`: the three endpoints, the annotation table, the schema cache for each runner image (one hour, no error caching, field `AppState.pi_schemas`), redaction, 501 for an old runner.
- `perry-layers`: `.agent/mcp.json` (joined by server name, workspace wins), an owned path, and `merged_settings_view` for the "merged" values. `mcp.json` was already a valid layer file name, so it shows in the config file list. A bad `mcp.json` gives 400 on `PUT` (the existing candidate check builds a plan).
- Client core: `Api::pi_settings_schema`, `Api::pi_settings`, `Api::global_pi_settings`, and store methods with a cache (`pi_schema`, `pi_settings`, `global_pi_settings`, `refresh_*`, `cached_*`, `invalidate_pi_settings`). A config file `PUT` or `DELETE` drops the values (not the schema).
- Fixture: both endpoints with a copy of the real pi 1.7.0 schema (`ui/fixture/pi-settings.schema.json`), plus the accessors `pi_schema_requests()` and `set_pi_schema_unsupported()`.
- Tests: runner (fake package dir, symlinked `pi`), 14 server API tests (rights for outsider, viewer, editor, owner and admin; redaction; merged values; cache; 501), `perry-layers` tests for `mcp.json`, client core cache tests (ticket and generation), fixture tests, a protocol wire test, and a source scan that the server never sends the four settings RPC commands.

What I did not do:

- No UI. No `models.json` form. No form for `mcp.json`.
- No check on the local stack (the orchestrator does that, see below).
- The annotation table holds top-level keys only. Nested keys follow their parent (for example `terminal.showImages` follows `terminal`).

Decisions to know:

- Redaction follows the design (any name with `key`, `token`, `secret`, `password` or `auth`), with two exceptions: `reserveTokens` and `keepRecentTokens`. Without them the compaction fields would be unreadable.
- `merged` is the workspace-visible view: global keys that the schema does not know are not in it. It includes the joined resource lists with absolute paths (`/ws/.config/global/...`) and the forced `defaultProjectTrust: "always"`. The merged view lists the conventional resource directories (names only, never file content).
- `values` has an entry for each key that the (filtered) global layer, the workspace layer or the merge has. Workspace keys that the schema does not know are in it. A client finds them with the schema.
- A `settings.json` that is not valid JSON in a layer gives 422 `invalid_settings` on `GET /pi/settings` and `GET /workspaces/{ws}/pi/settings`.

Orchestrator checks on the local stack (after the merge and the rebuild):

1. `GET /api/v1/workspaces/{ws}/pi/settings-schema` returns `pi_version` `1.7.0` and the schema with `perry` notes. A runner that is not recreated answers 501 (recreate the runner from the new image first: the old image has no `pi_schemas`).
2. `GET /api/v1/workspaces/{ws}/pi/settings` as owner: 200 and `values.defaultProjectTrust.merged = "always"`. As a viewer: 403.
3. `PUT` an `mcp.json` in the workspace layer, then check `/ws/.agent/mcp.json` in the runner.
4. The runner finds the pi package from `pi_bin`. In the image `pi` is a symbolic link into `/usr/local/lib/node_modules/@earendil-works/pi-coding-agent`. The unit test uses the same layout, but only the live check shows it for the real image.

### Orchestrator live check (2026-11-29)

- Runner recreated from the new image. `GET /workspaces/{ws}/pi/settings-schema` gave `pi_version` 1.7.0 and 61 annotations (the runner found the package through the real `pi` symlink).
- `GET /workspaces/{ws}/pi/settings` as owner: `defaultProvider` and `defaultModel` from the global layer, `defaultProjectTrust.merged = "always"`. `GET /pi/settings` gave the global layer.
- A workspace `mcp.json` PUT showed as `/ws/.agent/mcp.json` in the runner, and the DELETE removed it.
- Not checked live: the 501 from an old runner and the viewer 403 (server tests cover them).

## Follow-ups

For WI-058 (settings form UI):

- Calls: `store.pi_schema(server, ws)` (cached), `store.pi_settings(server, ws)` (cached, needs the config edit right: a viewer gets 403, so hide the page or show a read-only note), `store.global_pi_settings(server)` (admins). A config file write already drops the values. Use `refresh_*` to force a call. 501 means an old runner: show "Recreate the runner to use this page."
- Schema response: `{pi_version, schema, perry}`. `schema` is JSON Schema draft 2020-12 with `properties` for each top-level key. `perry[key] = {hidden, forced?, group, warning?}`. Groups: `Model`, `Interaction`, `Tools`, `Sessions and compaction`, `Network and retries`, `Shell`, `Resources`, `Other`. Do not show `hidden` keys. Show a `forced` key read-only with its value. Show `warning` under the row. `$schema` is a property of the schema and is hidden.
- Values response: `{values: {key: {global?, workspace?, merged?}}}`. A missing field means "not set in that layer". A JSON `null` is a real value. A redacted value is the string `"<redacted>"`: never write it back. If the form saves a key that still has `"<redacted>"`, keep the original value from the file (read the real file with the config file API, and change only the keys that the user edited).
- Marker for the layer that sets the value: `workspace` present → "this workspace"; else `global` present → "Instance"; else "default". Resource lists (`extensions`, `skills`, `prompts`, `packages`) are joined, so show both lists and not one winner.
- Write format: `PUT /workspaces/{ws}/config/files/settings.json` (or `/config/global/files/settings.json`) with `{content}` and `If-Match: <revision>` (`ConfigWrite::Replace(rev)`; `Create` when the file does not exist). Content: the full file, plain JSON, two-space indents, sorted top-level keys, a final newline, and all unknown keys kept. "Reset" removes the key. Read the layer file from the config file API (`GET .../config/files/settings.json`) for the revision and the full content. `GET /pi/settings` is the same global content as an object, without redaction, but it has no revision.
- The fixture serves both endpoints with the real schema. Use `FixtureServer::change_config_file` to set layer content, and `set_role` / `set_admin` for the rights.
- Nested keys (`compaction.*`, `retry.*`, ...) are objects in the values. The annotation is for the top-level key only.

Other:

- WI-059 can use `RunnerClient::pi_schemas` as the pattern for its `extensions` request (the runner reads files; no pi process).
- If pi adds a settings key, the server shows it in group `Other` with no hidden flag until someone adds it to the table.
