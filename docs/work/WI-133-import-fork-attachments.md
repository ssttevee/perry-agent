# WI-133: References to attachments in the copied part of a fork

- Status: done
- Wave: 44
- Depends on: 130
- Path: `crates/perry-protocol/src/import.rs` (validator), `crates/perry-server/src/api/imports.rs`, `crates/perry-runner/src/daemon/import_ops.rs`, `docs/import-format.md`, `docs/import-format.schema.json` (only if it changes)
- Branch: `ssttevee/import-fork-attachments`

## Goal

A side chat or a fork copies the lines of its parent byte for byte (`docs/import-format.md`, section 4.5). Before this item, a copied line could not hold a reference to an attachment (section 4.8), so the converter replaced the attachment with a text note in the parent and in the child. The user decided to allow the reference. Section 4.8 of `docs/import-format.md` now states the new rule. Make the validator, the server and the runner follow it.

## Scope

1. Validator: in the copied part of a child file, accept a reference that is valid in the parent line. For a fork of a fork, this can name a thread whose line the parent copied. A line after the copied part can only name the thread of its own file, as before.
2. Install: the runner replaces the reference in the child file with the installed path of the attachment of the named thread (the parent or an earlier thread of the same request). The bundle and the disk hold the file one time. Find how the server tells the runner the installed directory of another thread (for example, a map from thread key to import id in `ImportOp::Commit`). Keep the wire change compatible: a new field is optional.
3. Rollback: when the request fails and the route removes the threads, the attachments of a parent that a child refers to go too. No dangling path stays in a kept session.
4. Tests:
   - The validator accepts a parent reference in the copied part, and refuses one after the copied part.
   - A fork of a fork with a reference to the root in its copied part.
   - A route test with the fake runner: the child session file has the same installed path as the parent file.
   - The old test for `invalid_attachment_ref` in a copied part changes to the new rule.
5. Docs: correct section 4.8 if the code shows a detail that the text does not state. Update the status table in section 7 if needed.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- `docs/import-format.md` and the code agree.

## Log

What I did:

- Validator (`crates/perry-server/src/import/mod.rs`): a reference on line L of a side chat or fork is valid when L is at or before the fork line and the reference is valid on line L of the parent. This rule is recursive, so a fork of a fork can name the root. A line after the copied part can only name the own thread. A copied line that names the child itself is refused, because the parent line cannot name the child. `check_fork` now returns the fork line, and the check of the references runs after it. The error message of `invalid_attachment_ref` has no session content. The report (`SessionInfo.linked_keys`) lists the other thread keys that valid references name.
- Wire (`crates/perry-protocol/src/runner.rs`): a new operation `ImportOp::CommitLinked` with `linked`, a map from thread key to import id. I chose a new operation and not a new optional field of `Commit`. An old runner ignores an unknown field and would leave the reference as text. It refuses an unknown operation with `unsupported`, and the route gives 501 `runner_outdated`. `Commit` is unchanged, so a bundle without such references works with an old runner.
- Runner (`import_ops.rs`): a reference with a key of `linked` gets the path `.perry/attachments/<import id>/<name>`. The runner checks that the import id is valid and is not its own id, that no part of the path is a link, and that the file is a regular file. If a check fails, the commit fails with `not_found` before the file is published, and nothing stays. The runner never copies the file, so the bundle and the disk hold it one time. Any other reference names an attachment of the own import, as before. So a child attachment with the same name as a parent attachment gets its own path.
- Route (`api/imports.rs`): `run` sends `CommitLinked` only for a thread whose valid references name other threads. The map comes from the parent chain of the thread. A key that is not in the chain gives an internal error. The attachment is staged one time, for the thread that owns it.
- Rollback: no change was needed. The order is children first, and a failed commit removes the own directory of its import only. A kept session never points to a removed parent, because the route removes the parent after its children. A route test covers a failed linked commit.
- Tests: 5 new validator fixtures (1 valid, with a fork of a fork; 4 invalid), the old route test changed to the new rule, a route test for the linked commit (one staging, the map, the parent file), a route test for a failed linked commit, 4 runner tests (same path for parent and child, a name collision, a missing file, a link, the wire form).
- Docs: section 4.8 (copied part ends at the fork entry) and the `runner_outdated` row in section 7. `docs/import-format.schema.json` does not change.
- Codex plan and review: I used both. The plan changed my design for the old runner (a new operation). The review found no defect.

What I did not do:

- No live check with pi of an imported fork that holds such a reference.
- No test of a failure of the row insert after a linked commit (the existing rollback tests cover the order).
- I ran the checks on macOS only, as the task says.

Decisions:

- A new wire operation and not an optional field (see above). This is the one point that differs from the text of the work item ("a new field is optional").
- A copied reference to the child itself is refused.

What the orchestrator must check:

- Run `scripts/check-all.sh` on Linux and Windows. The runner code is Unix only, as before.

### Orchestrator checks after the merge

- `scripts/check-all.sh` on Linux (a dev executor): all 10 steps ok.
- `scripts/check-all.sh` on Windows: all 9 steps ok.
- `scripts/check-all.sh` on macOS: all 9 steps ok.
- The converter keeps the references in its WI-005.

## Follow-ups

- A cleanup job for installed files and attachment directories without a row (open since WI-129).
- A `#[ignore]` live test that starts pi on an imported fork with an attachment reference (`PERRY_PI_BIN`).
