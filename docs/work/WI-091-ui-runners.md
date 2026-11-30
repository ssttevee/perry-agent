# WI-091: UI: Runners settings, run_on rows, executor terminals

- Status: in-progress
- Wave: 24
- Depends on: 087
- Path: `ui/`, the UI fixture, `crates/perry-client-core`
- Branch: `ssttevee/ui-runner-settings-terminals`

## Goal

The UI of iteration 6. See `docs/design-v6.md` section 7.

## Scope

- `perry-client-core`: the executor REST calls and the `executor_status` event in the store.
- Settings > Instance > Runners (instance admins): the list, "Add runner" with the token and the three command blocks with copy buttons, "Waiting" then "Connected", the edit form (name, labels with "+", workspaces: All or a check list), Revoke with a confirm. Use the settings row layout and the schema form widgets where they fit.
- The `run_on` tool row: the target with an OS icon, the command, the status, the duration and the folded output.
- The panel "+" menu: "Terminal on <runner>" for each online executor of the workspace; the tab title has the runner name.
- The UI fixture serves the new endpoints and events with two fake executors (one macOS, one Linux) so that the web build shows them.

## Acceptance criteria

- GPUI tests for the Runners page (list, add flow, edit, revoke), the tool row and the menu entries.
- `ui/` passes fmt, clippy and tests. A Chrome check by the orchestrator at desktop and 390 px.

## Log

- Plan (codex design child): client-core first (REST calls, two caches: the admin list and one list for each workspace, `Change::Executors`, status updates, refresh after PATCH, DELETE and for unknown ids). Then the Runners page, the panel menu entries, the `run_on` row with a defensive parser and a fallback, the fixture, and tests. Risk: the enrollment answer has no executor id, so the UI matches the new runner by its unique name. I took the plan.
