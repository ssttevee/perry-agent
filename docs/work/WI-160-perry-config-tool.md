# WI-160: The perry_config tool

- Status: done
- Wave: 53
- Depends on: 158
- Path: `crates/perry-server` (the config actions in the agent action module), `docker/runner/pi/perry/` (a new part of the extension and its node test)
- Branch: `ssttevee/perry-config-tool`

## Goal

Implement the `perry_config` tool of section 6 of `docs/design-v10.md` with the levels of section 4.1. Use the code of the REST routes, not a copy.

## Scope

1. The areas `files`, `pi_settings`, `providers`, `env`, `secrets`, `projects`, `links`, with `scope` `workspace` and `instance`.
2. A secret value is never read back. The confirmation text names the secret, not its value.
3. The confirmation text of a file change has the path and a short diff.
4. The extension part and the tool text, with the note about secrets in the transcript.
5. Tests for each area, the levels, the instance scope for an admin and a non-admin, and the node test.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

- Read the design (sections 4.1, 6, 7.1, 7.2). Codex (`gpt-6.1-terra`, high effort, read only) made the plan first. I followed it, with these changes: `providers.discover` keeps `writes: true` (so it has a record), and the file delete takes the layer lock and does not change the route.
- Did: all areas and actions of `perry_config` in `agent_actions/config.rs`, for the scopes `workspace` and `instance`. Each action calls the handler of its REST route. `plan` keeps the version of the target and `execute` checks it again (file and `settings.json` and `models.json` by revision with `If-Match` and `If-None-Match`, env by revision, secrets by `updated_at`, projects and links by a snapshot). The dialog of a file change has the path and a short diff (bounded). A secret value is not in a plan, a dialog, a record, an error, a result or a log.
- Corrected five rights in the `CONFIG` block of `levels.rs` after the check against the REST routes (section 7.4).
- The extension part `docker/runner/pi/perry/config-tool.ts` with its node test, and one line in `index.ts`. It uses `node:http` and an own timer of 11 minutes and 15 seconds, because the `fetch` of Node stops after 5 minutes without headers. The tool text says which actions need a confirmation, that a confirmation can take minutes, and that a secret in the chat stays in the transcript.
- Tests: 38 new Rust tests in `agent_actions/config/tests.rs` (each area, shared and private levels, instance scope for an admin and a non-admin, deny, target conflicts, no secret in any output, the diff limits) and 16 node tests. I removed the `perry_config` line from the test `the_tools_have_no_actions_yet` in `agent_actions/tests.rs`, and added `perry_config` to the lists of tools in `index.test.mjs` and `side-chat.test.mjs`.
- Checks: `scripts/check-all.sh` on macOS passed (all 10 steps `ok`, `All checks passed.`), with `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0`. I did not run Linux or Windows (the task said to run macOS only). The acceptance criterion for Linux and Windows is open.
- Not done: the points under Follow-ups. The areas of the design only; no page for the record; the providers of `perry-providers.json` (WI-141) are not an area.

### Decisions

In `docs/design-v10.md` section 7.4.

### Codex results

- Plan (read only): rights table, the plan for each action, the risk list. Used.
- Review (read only, focus on secret leaks and target checks). Six findings. Fixed (1 to 3): `files.read` of `models.json` and `settings.json` showed stored keys; a URL with credentials in a provider entry; invalid JSON that skipped the redaction of a dialog. Open (4 to 6): see Follow-ups. No finding in the extension (wait, abort, field list), in the use of stored keys by `discover`, in the rights, or in the scope checks. This is why the status is `review`.

### Orchestrator

- Accepted as done. The open review points (writes that are not atomic with the target check, two-step provider writes, the file delete lock, the project and link window) are races with other writers at the same time. They stay as follow-ups (`docs/design-v10.md` section 7.4).
- Gap: the discovery providers of WI-141 (`perry-providers.json`) are not an area of the tool. These are the providers that the user uses most. Follow-up item.

### Orchestrator checks after the merge

- `main` at `dcf0717f` (WI-159 to WI-162): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on each branch; clippy, the node tests and the agent action tests ok on the merge.

## Follow-ups

- Secrets: a conditional write and delete by a unique revision in `put_secret` and `delete_secret` (the `updated_at` is a time stamp). Then `execute` of `secrets.set`, `secrets.delete` and the providers can close the window between the check and the write.
- Providers: one transaction for `models.json` and the key secret. Today a failure of the second write leaves the file changed. The error says so.
- Files: a conditional delete by revision in the database layer and in the route `DELETE`. Today only writers that take the layer lock are kept out.
- Projects and links: a conditional update or delete by the snapshot (one database operation).
- Pi settings: check the value against the full JSON Schema (today the JSON type only).
- Providers of the app (`perry-providers.json`, WI-141): an area or an option of `providers` for them, so an agent can use model discovery for a provider.
- Run `scripts/check-all.sh` on Linux and Windows (not run in this item).
- `agent_actions/tests.rs`: the test `the_tools_have_no_actions_yet` lists the tools that have no code. WI-159 and WI-161 must remove their line too. The three items change the same lines, so expect a trivial merge conflict.
