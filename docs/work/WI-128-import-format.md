# WI-128: Session import format (perry-import-v1)

- Status: done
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

What I did:

- Wrote `docs/import-format.md`: the spec of `perry-import-v1` (tar layout, limits, manifest fields, session file rules, fork and delegate rules, attachment references, what Perry does with each field, the error codes, a writer checklist).
- Wrote `docs/import-format.schema.json` (JSON Schema draft 2020-12). It enforces required fields, nullability, patterns, limits and the rules of the thread kinds.
- Added `perry_protocol::import` (`crates/perry-protocol/src/import.rs`): manifest types, `ImportLimits`, `ImportIssue` and its codes, `parse_manifest`, `validate_manifest`, and the pure rules (keys, ids, paths, times, attachment references). It has no I/O and it works on Windows and wasm.
- Added `perry_server::import::validate_bundle` (`crates/perry-server/src/import/`): it reads a tar stream once, applies the limits while it reads, and checks the manifest, the paths, each session file (header, linear chain, entry and message fields, images, tool calls, attachment references) and the links across files (fork prefix, delegate call). It writes nothing.
- Added a deterministic bundle builder and 35 fixture bundles (`crates/perry-server/tests/import_format/builder.rs`, `crates/perry-server/tests/fixtures/import/*.tar`). `PERRY_UPDATE_FIXTURES=1` writes them again. A test fails when a file is not current.
- Tests check: each fixture against the validator and (for valid ones) against the schema and a Rust round trip; about 45 changed manifests with the answer of the schema and of the Rust rules; the error code table in the spec against the code; the size, file, line and error count limits.
- Added `tar` (dependency) and `jsonschema` (dev-dependency, no default features) to `crates/perry-server/Cargo.toml`. `Cargo.lock` changed. The root `Cargo.toml` did not change.
- Codex plan and review: I used both. I fixed all 6 review findings (bytes after the tar end, duplicate directories, a compaction that points to itself, a result before its call, a `session_info` with no name, the error cap for manifest errors) and added tests for them.

Decisions that go beyond the work item:

- Added `source_id` (string or null) to projects and threads. It is the stable identity for idempotency (`source.app` + `source_id`). A bundle-local key does not work across exports.
- Keys are lower case only (`^[a-z0-9][a-z0-9_-]{0,63}$`), because they are in file names.
- `manifest.json` must be the first file. Perry then reads the tar file in one pass.
- Attachment references in session text: `<perry-import://attachments/<thread key>/<name>>`. The route replaces them with the installed path.
- A thread can be a delegate, side chat or fork only of a `root` or `fork` of the same project. A fork keeps `parent_key` as information.
- Unmatched tool calls and results are warnings. Everything else in the codes table is an error.
- Limits: 256 MiB bundle, 10,000 files, 8 MiB line, 25 MiB attachment, 1 MiB manifest, 240 byte paths, 1,000 projects, 5,000 threads.

What I did not do:

- No route, runner request or rows (WI-129). No child install (WI-130).
- The validator does not match projects to a workspace. WI-129 must do this (by `git_remote`).
- I did not run a live pi on a fixture file (no `pi` check of the fixture sessions). The session rules come from the research and the pi 1.7.0 type files only.
- The validator does not check the content of `details`, `data` or `arguments`.
- I ran `scripts/check-all.sh` on this Mac (macOS). The orchestrator must run it on Linux and Windows. On Windows the root steps skip `perry-server`, so only the protocol unit tests run there.

What the orchestrator must check:

- Run `scripts/check-all.sh` on Linux and Windows.
- Read section 6 of the spec ("What Perry does with the fields"). It states what WI-129 and WI-130 will do. Change it if you want other behavior.
- Check that the fixtures and the spec are what the converter team needs. Give them `docs/import-format.md`, the schema and the fixture directory.
- `Cargo.lock` adds `tar` and the `jsonschema` tree (dev only).

## Follow-ups

- WI-129: replace `header.cwd` and `parentSession`, choose a safe installed file name (`<timestamp>_<header id>.jsonl`; the runner finds files by the `_<id>.jsonl` suffix, so avoid id collisions), replace attachment references with installed paths, use `source.app` + `source_id` for idempotency (a column or table), and add a route error for a project that does not match.
- WI-129: decide how the route gets the validator input without a second copy of the bundle in memory (the validator takes any `Read`, so a spooled temp file works).
- WI-130: rewrite `parentSession` for forks and side chats, and set `fork_entry_id`, `delegate_key` and `forked_from` from the manifest.
- Open question for the converter: pi can need more fields in a session entry than the validator checks (for example, extension data). Run one converted bundle through a real pi (`PERRY_PI_BIN`, `#[ignore]` test) before the first release.
- Open question for the converter: no field says which `source_id` belongs to which Perry user or machine. Two users who import the same thread into one workspace get the 409 case. Decide if this is right.
- Open question: Perry could add a `compaction`-aware size hint so that a writer knows the token size of a thread. Not needed for v1.
- Optional: a `perry-import validate <file>` command, so that a converter team can check a bundle without Rust tests.
