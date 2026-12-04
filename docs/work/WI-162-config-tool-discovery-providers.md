# WI-162: perry_config manages the discovery providers

- Status: done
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

- Done. macOS: `scripts/check-all.sh` passes, all 10 steps ok. Linux and Windows are for the orchestrator. The live check (a private session adds a discovery provider and its models show in the model list) is not done; the orchestrator does it after the merge.
- Code: `agent_actions/config.rs` (area `discovery_providers`; tests in `config/tests.rs`), the `CONFIG` block and level test of `levels.rs`, `docker/runner/pi/perry/config-tool.ts` and its test, `docs/design-v10.md` section 7.4.
- Codex plan (`gpt-6.1-terra`, high): sound, I used it.
- Codex review (focus: key leaks): 3 findings. (1) Real, fixed: a `baseUrl` with an unknown query name (for example `sig`) showed in the dialog, `files.read` and `list`. Now `set` refuses any query and fragment, and a hand-written one is hidden. (2) Not a defect: `delete` cannot remove the key of an entry of the other area, because `models_without` gives `not_found` first. A test now checks it. (3) Real, fixed in part: two sets of one id in the two areas could both pass the collision check. One lock serializes the sets of this tool.
- Decisions:
  - Own area `discovery_providers`, not a `kind` argument of `providers`: the file, the entry format and `refresh` differ, and the calls of `providers` stay the same.
  - One code for both files: `plan_entry_set`, `plan_entry_delete`, `run_entry_set`, `run_entry_delete`, `list_entries` with an `EntryFile` value. `providers` uses them too.
  - `refresh` calls the handler of `GET /workspaces/{ws}/models`. The short pi process loads the Perry extension, which reads the key in the container. The server never reads the key. The answer can be the last good list when the endpoint fails.
  - `perry-providers.json` is a key file for `files.read`, dialogs and `list`.
- Not done:
  - A running session keeps its old model list until it restarts. `refresh` does not restart sessions.
  - The same-layer id collision is not atomic against a writer that is not this tool (the settings page).
  - The file write and the key write are not one transaction (as for `providers`).
  - A key in the path of `baseUrl` cannot be detected. The tool text says that it must not be there.
  - The instance `refresh` shows the model list of the workspace of the session.

### Orchestrator checks after the merge

- `main` at `dcf0717f` (WI-159 to WI-162): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on each branch; clippy, the node tests and the agent action tests ok on the merge.

## Follow-ups

- A conditional write over `perry-providers.json`, `models.json` and the key (one transaction) in the database layer. It closes the id race with the page and the half change of file and key.
- `refresh` that restarts the idle sessions of the workspace, so that they see the new models at once.
- The live check of acceptance criterion 2 on a real server.
