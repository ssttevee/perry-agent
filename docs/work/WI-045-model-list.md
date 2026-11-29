# WI-045: Model list and model picker

- Status: in-progress
- Wave: 11
- Depends on: —
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/perry-ui`, `ui/fixture`
- Branch: ssttevee/add-model-thinking-controls

## Goal

Fill the model picker and the thinking control from the model server. See `docs/design-v3.md` section 3.

## Scope

- Runner `models` request: an isolated short `pi --mode rpc --no-session` (never a live session), `get_available_models`, then for each reasoning model `set_model` and `get_available_thinking_levels` (it applies to the current model only); the 60 s cache keyed by `cwd` and dropped on `sync_config`; errors as in section 3. Check the exact pi 1.7.0 RPC shapes in `docs/rpc-commands.md` of the npm package (an unpacked copy is at `<scratch dir>`).
- REST `GET /workspaces/{ws}/models` with the default model from the generated settings.
- Client core call and cache for each workspace.
- UI: the popover model list (grouped by provider, filter field) and the thinking control in the draft and in the prompt box. Remove the free-text model dialog. This item owns these controls (WI-043 does not change them).
- UI fixture: two providers with a few models, one with reasoning.

## Acceptance criteria

- Runner tests with a fake pi: the short process, the level calls for each reasoning model, the cache and its drop on `sync_config`, a pi failure.
- Server API test for the endpoint and its rights.
- GPUI tests: pick a model and a thinking level in the draft (the create request carries them) and in a live session (the model call carries them); a model without reasoning shows only "off".
- A check with the real `strata` provider on the local stack (by the orchestrator).
- Root and `ui/` pass fmt, clippy and tests.

## Log

### Plan (codex/gpt-6.1-terra, high)

1. Protocol: `ModelInfo {provider, id, name, reasoning, thinking_levels}`, runner `models {id, cwd}` and `models_result {id, models}`, REST `{items, default?}`. Update the README.
2. Runner: a short pi process with `--mode rpc --no-session`, the agent dir and the requested `cwd`. Read `data.models`. For each reasoning model send `set_model` and then `get_available_thinking_levels`. Other models get `["off"]`. Stop the process on success and on failure.
3. Runner cache: 60 s for each `cwd`. A `sync_config` drops it. A query that started before a sync must not fill the cache again (generation check). Do not cache errors.
4. Server: `GET /workspaces/{ws}/models` with the `View` right. The default comes from the merged settings. A pi failure gives 502 with the text. Add a runner client method, the pool adapter and the fake.
5. Client core: the call and a cache for each workspace, with loading, error and retry. An older answer must not replace a newer one.
6. UI: one shared picker (model list grouped by provider, filter, thinking levels of the model in effect) for the draft and the prompt box. Reset a level that the new model lacks. Show "default model (not found)". Remove the old model dialog.
7. Fixture and tests: two providers, one reasoning model. Fake pi, server and GPUI tests.

Risks named by the plan: the endpoint has no project, so a project `.pi` model list can differ. The create call takes one model string, and the live call takes provider and ID. A live session stores only the model ID.

