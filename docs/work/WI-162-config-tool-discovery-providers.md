# WI-162: perry_config manages the discovery providers

- Status: in-progress
- Wave: 54
- Depends on: 160
- Path: `crates/perry-server/src/api/agent_actions/config.rs`, the `CONFIG` block of `agent_actions/levels.rs`, `docker/runner/pi/perry/config-tool.ts` and its test, `docs/design-v10.md` section 7.4
- Branch: `ssttevee/config-tool-discovery`

## Goal

The `perry_config` tool (WI-160) manages the providers of `models.json`. The providers that discover their models (WI-141, `perry-providers.json` in the layers, `docs/design.md` "Model discovery") are not an area of the tool. These are the providers that the user uses most (custom OpenAI-compatible endpoints). Add them.

## Scope

1. A new area of `perry_config` for the discovery providers (for example `discovery_providers`, or a `kind` argument on `providers`; decide and write why), with `list`, `set`, `delete` and `refresh` (discover the models again), at the `workspace` and `instance` scopes.
2. Use the same code as the settings page and the REST routes that write `perry-providers.json` and the key secret (`provider.<id>`). Do not copy it.
3. The levels follow the `providers` rows of section 4.1 (shared: confirm; private: free; instance: confirm in a private session, `no` in a shared one). Add the rows and their lines in the level test.
4. The key is never read back and never in a dialog, the record or a log. The dialog shows the provider id, the base URL without credentials, and the change.
5. `execute` fails with a conflict when the file changed since `plan`.
6. The tool text: how to add an OpenAI-compatible endpoint with discovery in one call.
7. Tests: list, set, delete, refresh, both scopes, the levels, a key that never shows, a conflict, and the node test.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- Live: a private session adds a discovery provider, and its models show in the model list.

## Log

## Follow-ups
