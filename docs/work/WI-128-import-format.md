# WI-128: Session import format (perry-import-v1)

- Status: in-progress
- Wave: 41
- Depends on: none
- Path: `docs/import-format.md`, `docs/import-format.schema.json`, `crates/perry-protocol/` (bundle types, if useful), test fixtures under `crates/perry-server/tests/fixtures/import/`
- Branch: `ssttevee/import-format`

## Goal

Perry gets a generic, documented format to import agent sessions from other tools. Any tool can write it. Perry does not know the source app. The first writer is a T3 Code converter in a separate repository (`ssttevee/perry-agent-importer-t3`). That converter checks its output against the schema of this item.

Read `docs/research/t3-import.md`, sections 3.4, 4, 5.3 and 9 (section 9 wins where they differ). This is item I1 of section 9.2.

## Scope

1. Write `docs/import-format.md`: the bundle `perry-import-v1`.
   - A tar file (not compressed; the transport can compress).
   - `manifest.json`: `format`, `harness` (now only `"pi"`), `session_format` (for example `"pi-session-v3"`), `source {app, version, exported_at}` (free text, Perry shows it only), `projects[] {key, name, git_remote, default_branch}`, `threads[] {key, project_key, title, created_at, updated_at, kind (root, delegate, side_chat, fork), parent_key, parent_tool_call_id, fork_entry_id, file, model_hint, archived, branch}`, `warnings[]`, counts.
   - `sessions/<key>.jsonl`: finished pi session files. List what a file must contain (research section 3.4). Times stay the original times.
   - `attachments/<key>/<name>`: files that the threads refer to.
   - The limits that Perry applies: bundle size, line length, file count, the id syntax, the path rules (no absolute paths, no `..`).
   - What Perry does with each field, and what it refuses (an unknown harness or session format, a thread whose project is not in the workspace, a child with no parent).
2. Write a JSON Schema for `manifest.json` (`docs/import-format.schema.json`). The converter uses it in its tests.
3. Make fixture bundles for the Perry tests: one root thread, a root with a delegate and a side chat, a fork, and bad bundles (bad path, unknown harness, missing parent, too large line). Make them with a small script or a test helper, not by hand, so that they stay valid.
4. Add Rust types for the manifest and a validator (in the crate that I2 will use, probably `perry-server` or `perry-protocol`). Test the validator with the fixtures. The validator does not write anything; I2 adds the route.
5. Keep the format generic. Do not use T3 names in the format. `source.app` is the only place for the name of the source app.

## Out of scope

- The server route, the runner request and the rows (WI-129).
- Children in the import (WI-130), except their fields in the format.
- The converter (separate repository).

## Acceptance criteria

- `docs/import-format.md` and the schema exist and agree with the Rust types (a test checks the fixtures against both).
- `scripts/check-all.sh` passes on Linux. The orchestrator runs it on macOS and Windows.

## Log

## Follow-ups
