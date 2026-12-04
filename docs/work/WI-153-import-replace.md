# WI-153: Import replace mode for threads that did not change

- Status: in-progress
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

## Follow-ups
