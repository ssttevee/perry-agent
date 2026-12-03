# WI-129: Session import route and runner request

- Status: done
- Wave: 42
- Depends on: 128
- Path: `crates/perry-server/src/api/`, `crates/perry-runner/`, `crates/perry-protocol/`, a migration `0129_*.sql`
- Branch: `ssttevee/import-route`

## Goal

Item I2 of `docs/research/t3-import.md` section 9.2. Perry imports the root threads of a `perry-import-v1` bundle (`docs/import-format.md`, WI-128) into a workspace.

## Scope

- `POST /workspaces/{ws}/imports` (right `Edit` on the workspace), with the bundle as the body and its own body limit. The answer lists `{key, session_id}` and the warnings.
- The runner request `import_session`: write each session file through a temporary name and a rename, rewrite `header.cwd`, check the path rules, never overwrite. An old runner answers `unsupported`.
- The rows: the worktree on the thread branch (or a chat directory), the session row, `pi_session_file`. Status `stopped` (WI-134 changed it from `idle`).
- Idempotency: `sessions.imported_from` (unique per workspace). A second import of the same thread gives the same session or 409.
- Cleanup on failure: rows, worktree and files.
- The route refuses a thread whose project is not in the workspace. It does not make workspaces or projects.
- Treat the bundle as untrusted (research section 5.4).

## Log

What I did:

- Protocol: `ServerToRunner::ImportSession { op: ImportOp }` with `put`, `commit` and `abort`, the answer `RunnerToServer::SessionImported`, and the REST types `ImportResponse`, `ImportedSession` and `ImportSource`. Pure helpers in `perry_protocol::import`: `normalize_git_remote` and `replace_attachment_refs`.
- Runner (`daemon/import_ops.rs`): the server sends the files in chunks, and the runner stages them in `<ws_root>/.perry/imports/<import id>/`. `commit` rewrites the header (`cwd`, no `parentSession`, a new `id` when another file has it), replaces the attachment references, moves the attachments to `<ws_root>/.perry/attachments/<import id>/` and publishes the file as `<time>_<id>.jsonl` with a hard link (no replace). It checks names, ids, offsets, sizes and links. The runner removes old staged files at start. An old runner answers `unsupported`, and the route gives 501 `runner_outdated`.
- Server (`api/imports.rs`): `POST /workspaces/{ws}/imports`. The body goes to an unnamed temporary file (limit `api.max_import_bytes`, 256 MiB). Pass 1 validates it. Then the route matches each root with a project by the normalized git remote, and refuses the whole request when a root has no match or more than one. Pass 2 streams the files of the roots to the runner. Then, for each root, it makes the worktree, commits, and stores the row in one insert (`create_imported_session`). The status is `stopped` (WI-134 changed it from `idle`), no pi process starts, and the times are the original times.
- All or nothing: a failure removes the rows, worktrees and runner files of this request. The work runs in its own task, so a closed connection does not stop it half way. A lost answer of a commit or of a worktree is also cleaned up (the runner keeps the name of the installed file in the staging directory until the abort).
- Idempotency: migration `0129_imports.sql` adds `sessions.imported_from` and `imported_source` (both NULL) and a unique index on `(workspace_id, imported_from)`. `imported_from` is the JSON array `[source.app, source_id]`. A second import gives 409 `already_imported` (not the same session). Imports of a workspace run one after the other. A thread without `source_id` is imported each time, with a warning.
- Children (delegate, side chat, fork) are skipped, with one warning each. An archived thread makes an archived `stopped` session with no worktree.
- Tests: 24 server tests with the fake runner (rights, limits, matching, branch fallback, repeat, concurrent import, old runner, cleanup at each step, chunks), 12 runner unit tests and 2 runner tests through the client, protocol tests. I updated `docs/import-format.md` (sections 6 and 7), `docs/design.md` and `docs/perry-server.example.toml`.
- Codex plan and review: I used both. I fixed the 4 review findings (a cancelled request, a lost commit answer, the no-replace fallback, a cleanup that could remove an old directory).

Decisions that go beyond the work item:

- The right is `UseSessions` (the right of a new session). There is no right called `Edit`.
- An unmatched project refuses the whole request (400), and does not skip only that thread. So a request never half-imports.
- A repeat gives 409 and not the same session.
- A branch that the project does not have falls back to the default branch, with a warning. A git error is an error of the request.
- A chat import is not possible: the format needs a project for each thread, so the chat directory case has no code.
- The `Cargo.toml` of `perry-server` has `tempfile` as a dependency now and `fs` in the Tokio features.

What I did not do:

- No children (WI-130). The code is ready for it: `plan` skips by kind, and `Created` and `rollback` take any number of roots.
- No recovery job for a server crash between the runner commit and the row insert. The runner keeps such a file and its attachment directory. The staged files are removed at the next runner start after one hour, but an installed file or attachment directory of a crashed import stays.
- No live pi check of an imported file.
- I did not run the checks on Linux and Windows. The tool `run_on` is not available to me. I ran `scripts/check-all.sh` on this Mac only.
- The runner code is Unix only (as the attachment code is).

What the orchestrator must check:

- Run `scripts/check-all.sh` on Linux and Windows.
- Read section 6 and the status table in section 7 of `docs/import-format.md`. They state the route behavior (for example 400 for an unmatched project).
- Decide if an unmatched project should refuse the request or skip the thread.
- WI-130 needs to extend `plan` and `run` in `api/imports.rs` and the `rollback` order (parent first).

What the user must test:

- Import a real bundle into a workspace that has the project, and open the session. Send a first prompt, and check that pi continues from the imported history (this needs a live pi).
- Import the same bundle again and check for the 409.
- Check an imported attachment path in the transcript.

### Orchestrator checks after the merge

- `scripts/check-all.sh` on Linux (a dev executor, with mise): all 10 steps ok.
- `scripts/check-all.sh` on Windows: all 9 steps ok. This run also covers WI-132.
- macOS: the child run on the branch passed.
- Decision (2026-12-03): keep it. A project that does not match refuses the whole request, so a request never half-imports. The converter picks the threads of one project.

## Follow-ups

- WI-130: children. Use `imported_from` for the child identity too. Rewrite `parentSession`. Fork points and `delegate_key`.
- A cleanup job for installed files and attachment directories without a row (after a server crash). The runner could list its import ids, and the server could remove the ones that no row uses.
- A `#[ignore]` live test that starts pi (`PERRY_PI_BIN`) on an installed file.
- A client for the route in `perry-client-core` and the "Import" action in the UI.
- An attachment table row for imported attachments, if the UI needs to list them.
