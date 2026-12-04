# WI-153: Import replace mode for threads that did not change

- Status: done
- Wave: 49
- Depends on: –
- Path: `crates/perry-server/src/api/imports.rs`, `crates/perry-server/src/import/`, `crates/perry-runner/src/daemon/import_ops.rs`, the runner import messages in `crates/perry-protocol`, `docs/import-format.md`
- Branch: `ssttevee/import-replace`

## Goal

The first converter wrote only one digest (a `compaction` entry) for a long thread, at the end of the file. Pi uses the latest compaction on the path to the leaf. A fork from an earlier message does not have the digest, so the model gets the full history (one live fork had 2.8M tokens, over the limit of 1M). The converter will write checkpoint digests (converter WI-007). The threads that are already imported must get the new files too, but a second import gives 409 `already_imported`.

The user decided: add a replace mode to the import. A thread that was imported before, and that did not change since its import, gets the new file. The session keeps its id, its row and its links.

## Contract (shared with converter WI-007)

1. `POST /workspaces/{ws}/imports?replace=unchanged`. Without the parameter, the route works as today. An unknown value of `replace` gives 400.
2. A thread of the bundle that has no earlier session (by `source.app` and `source_id`) is imported as today.
3. A thread with an earlier session S in the workspace is a replace candidate. S is unchanged when:
   - each entry of the current session file of S, other than a `compaction` entry, has an entry with the same `id` and the same `type` in the new file of the thread;
   - S has no live pi process (status `stopped` or no process), and no prompt is in flight;
   - S has the same kind as the thread, and the same parent session (for a child).
4. The unit of a replace is a root thread with all its children in the bundle. If one session of the unit is not unchanged, the route skips the whole unit. A skip is not an error.
5. The route replaces each unchanged unit: the new session file, the attachments, the title and the other fields that the import sets. It keeps the session id, the `imported_from` value, the row, the links, the messages of linked workspaces, and the sessions that Perry made from S (forks made in Perry, side chats made in Perry). A Perry fork of S keeps its own file.
6. The answer of a request with `replace=unchanged` has the existing fields and these new fields:
   - `replaced`: a list of `{ "key": <thread key>, "session_id": <id> }`.
   - `skipped`: a list of `{ "key": <thread key>, "session_id": <id>, "reason": <code> }`. The codes: `changed_since_import`, `session_active`, `kind_changed`, `parent_changed`.
7. A replace that fails in the middle leaves each session with its old file or its new file, never a half file. The old file of a replaced session goes away only after the new file is in place.
8. An old runner that does not know the replace operation gives a clear error (for example 409 `runner_too_old`), and the route changes nothing.

## Scope

1. The server route, the rules above, and the answer fields.
2. The runner: the check "unchanged" (it reads the current file of S) and the replace of the file and attachments. Keep the install crash safe, as the current import is.
3. Protocol: the new runner messages or fields, wire compatible with old peers.
4. `docs/import-format.md`: a new section for the replace mode, the answer fields, and the skip codes. Add a note to section 9 (writer checklist): non-compaction entry ids must stay the same for the same source data, so that a replace can match them.
5. Tests: a replace of an unchanged root with a child; a skip after a new entry in S; a skip of an active session; a new thread in the same bundle; a Perry fork of S keeps its file; an old runner; a failure in the middle (old file stays).

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- On the live server, a re-import of the Fabrum threads with `replace=unchanged` replaces them, and a fork from an early message of a long thread has a digest before the fork point.

## Log

### What I did

- Protocol: two new runner operations, `check_unchanged` and `replace`. They are new operations, so an old runner answers `unsupported`. The import answer has the new optional fields `replaced` and `skipped` (types `SkippedImport` and `SkipReason`). Old operations keep their wire form.
- Runner (`import_ops.rs`): `check_unchanged` is read only. It compares each non-compaction entry of the installed file with the staged file by `id` and `type`. `replace` checks again under the commit lock and then moves the new file over the installed file with one atomic rename. The file keeps its name and its pi session id. The old attachments stay.
- Server (`api/imports.rs`): the query `replace=unchanged` (400 for other values). `plan` keeps the earlier session as a candidate. `decide` uses the rows to find the kind, the parent and the status. A unit is a tree under a thread that has no parent. The route locks each existing session, stages the files, asks the runner to check, and then replaces. The DB function `replace_imported_session` updates the title, the source and the original times.
- Docs: section 10 of `docs/import-format.md` (replace mode, answer fields, skip codes, old runner), the 409 `runner_too_old` row in section 7, and a writer rule about stable entry ids in section 9.
- Tests: runner unit tests, a wire test, and route tests. The route tests cover an unchanged root with children, a changed session, an active session, a new thread in the same bundle, a new child of a replaced and of a skipped root, a Perry fork, an old runner, a failure in the middle, kind and parent changes, and the 400 for an unknown value.
- `scripts/check-all.sh` passes on macOS. Linux and Windows are for the orchestrator.

### Decisions

- Replace in place. The new file takes the place of the old file with an atomic rename. So the session keeps its file name, pi session id and path (forks and side chats name the path in `parentSession`). No migration and no recovery record are needed. Contract point 7 holds: each file is old or new, never a half file.
- No migration (the item needs none).
- "Active": the row status is not `stopped` or `error`. The route holds the lock of the session (the prompt route holds the same lock until pi accepts the prompt) and reads the row again under the lock. The runner does not report process state, so a start path that does not take the session lock is not covered (delegate and side chat prompts take only the parent lock).
- The contract does not say which code a session gets when another session of its unit makes the unit skip. A session that fails gets its own code. The other existing sessions get the code of the first failure in manifest order. A new thread of a skipped unit is not imported. It gets a warning and is not in `skipped` (it has no session).
- A unit includes forks and their children (all threads below a thread without a parent).
- `sessions` in the answer lists only new sessions. The status is 200 when the route made no session, else 201.
- An archived session stays archived. Its row data keeps `cwd` and worktree.
- Staged files of a replace stay in the staging directory after success. The runner writes a `replaced` mark before the swap. An abort then keeps the attachments, so a lost answer cannot break the paths in the new file.

### Codex results

- Plan (gpt-6.1-terra, high): I used the separate operations, the unit rules and the lock idea. I did not use its recovery record and startup recovery, because the in-place swap does not need them. It also noted the open point about the skip reason (see Decisions).
- Review (same model): two important findings, both fixed. (1) A lost answer of `replace` followed by an abort could remove the new attachments: the runner now writes the `replaced` mark and keeps them. (2) Locking in manifest order could deadlock with an archive when a bundle changed the parent links: the locks now follow the existing sessions (no parent first, then children, then id).

### What I did not do

- No test for the lock order and no test for a prompt that runs at the same time.
- No live check on a real server (the acceptance check with the real threads is for the orchestrator).
- Linux and Windows checks.
- No runner-side check of the live pi process. A runner that cannot see the server rows could add it later.

### Orchestrator checks after the merge

- `main` at `0837810c`: `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.
- Live check (dev.16): the replace of the Fabrum threads replaced 87 sessions and skipped one unit of 78 sessions as `changed_since_import`. The cause: pi wrote `thinking_level_change` and `model_change` entries into the root file when the user opened it and forked from it. Fix by the orchestrator: the check also ignores these two types (`REPLACEABLE_TYPES` in the runner). The section 10 rule in `docs/import-format.md` names them.
- `main` at `7f219374`: `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS: `cargo test` and `cargo clippy` of `perry-runner` ok.
- Live check (dev.17): the replace of the Fabrum threads replaced all 165 sessions; the long root file has 3 digests. The replace of the large Perry thread replaced 471 sessions and imported 68 new threads of the same T3 thread; the main file has 30 digests.

## Follow-ups

- Run the live check: re-import the real threads with `replace=unchanged` and read a fork from an early message.
- Let the runner refuse a replace when a pi process uses the file (defense in depth for start paths without the session lock).
- Remove staging directories of finished replaces sooner (now the sweep removes them by age).
- Add a test for the lock order with a concurrent archive.
