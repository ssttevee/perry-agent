# WI-091: UI: Runners settings, run_on rows, executor terminals

- Status: done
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
- Done, client-core: `Api` calls for the executor list, the workspace list, enrollments, PATCH and DELETE. The store keeps an admin list and one list for each workspace, with `Change::Executors`. The `executor_status` event updates the status in all lists. An event for an unknown executor, and each new connection, load the loaded lists again. A request ticket stops an older answer from replacing a newer one. `ClientStore::create_executor_terminal` sends `executor`.
- Done, Settings > Instance > Runners (`views/settings/runners.rs`): the list (status dot, OS icon, name, os/arch, version, last seen or "online", address, access, label chips), "Add runner", the edit form (name, labels with "+" and remove, workspaces All or check boxes), and Revoke with a confirm click. The page loads the list when it opens and after its own PATCH and DELETE.
- Done, panel: the "+" menu has "Terminal on <runner>" for each online runner of the workspace, after the other entries (a list that loads late must not move "Side chat"). The tab title is `<runner> · <title>`. A 409 `executor_offline` shows "The runner ... is offline" in the panel overlay and loads the list again.
- Done, `run_on` row: the OS icon, the runner, the command, the status (running, `exit N`), the duration and a chevron. The body shows the options line and the normal tool body (arguments and raw output). `model::runners::run_on_info` needs `target` and `command` as text, else the normal tool row shows the call.
- Done, fixture: two runners (`mac-mini` macOS online with the label `team=ci`, `linux-box` Linux offline), the endpoints, enrollment with `connect_enrolled` and `set_executor_status` for tests (`set_auto_connect` connects a runner 4 s after an enrollment for the manual run), runner terminals (404, 403, 409), and fake `run_on` calls for a prompt with the word `run_on`.
- Decisions:
  - "Add runner" and the edit form are inline cards on the page, not modal dialogs. They work at 390 px and need no overlay.
  - The enrollment answer has no executor id. The page links the new runner by its unique name: "Connected" shows when an online, not revoked runner has the planned name.
  - The token lives only in the add panel state. Done, Cancel and a new edit drop it. An answer that arrives after a Cancel is dropped.
  - The `run_on` result text format is a guess for WI-090: header lines `Target:`, `Exit code:`, `Duration:` and `Output:`, then the output. The parser also reads `details.target`, `details.exit_code` and `details.duration_ms` (they win). A text without a known header is all output. The row shows the raw output, because the find highlights use the raw text.
- Review (codex review child), three findings, all fixed: (1) an enrollment answer after Cancel brought the token back: an epoch now drops it. (2) overlapping list requests could undo a newer list: request tickets. (3) the "+" menu had no height limit: `max_h` 320 px with scroll.
- Not done: no change in `crates/perry-protocol`. No "Terminal on" button in the empty panel (only the "+" menu). No Chrome check of the web build (the orchestrator does it). A rename, a label or an access change of another admin shows in the page only after a reload of the page (no event).
- Checks: `cargo fmt`, `clippy -D warnings` and `cargo test` in `ui/` and for `perry-client-core`, `scripts/check-all.sh` passes after the merge of `main` (the root workspace, `ui/` and the web check). The test `resize_and_limits` of `perry-runner` failed once under load and passed on a rerun.

## Follow-ups

- WI-088 or WI-090: agree on the `run_on` result text. If the tool result has `details` with `target`, `exit_code` and `duration_ms`, the UI reads them first. Change `parse_run_on_result` if the text differs.
- WI-088: an `executor_updated` event (or reuse of `executor_status`) after a rename, label or access change would let other clients refresh at once.
- The enrollment answer could carry the future `executor_id`, so that the page does not match by name.
- The empty panel could offer "Terminal on <runner>" buttons.
