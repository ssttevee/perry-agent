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
