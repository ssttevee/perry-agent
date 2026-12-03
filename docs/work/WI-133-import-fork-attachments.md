# WI-133: References to attachments in the copied part of a fork

- Status: in-progress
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
