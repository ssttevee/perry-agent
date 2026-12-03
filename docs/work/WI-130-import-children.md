# WI-130: Child threads in the session import

- Status: done
- Wave: 43
- Depends on: 129
- Path: `crates/perry-server/src/api/`, `crates/perry-runner/`
- Branch: `ssttevee/import-children`

## Goal

Item I3 of `docs/research/t3-import.md` section 9.2. The import also makes the child threads of a bundle: delegates, side chats and forks, with the links of the Perry thread tree (`parent_session_id`, `delegate_key`, `fork_entry_id`, `forked_from`). Deeper trees are flattened to depth 1, and the title holds the old parent (research section 9, decision 3).

## Log

What I did:

- Route (`api/imports.rs`): the route now imports all thread kinds in manifest order. `plan` checks the identity (`imported_from`) of every thread and finds the parent of each child. Roots and forks get a worktree. Delegates and side chats use the `cwd` of the parent and have no worktree. `run` keeps the row, `cwd` and installed file of each stored thread, so a child can link to its parent.
- Links: a delegate gets `parent_session_id` and `delegate_key` (`<parent session id>/<parent_tool_call_id>`). A side chat gets `parent_session_id` and `fork_entry_id`. A fork gets `forked_from` and is top-level. The new `ImportLink` in `NewImport` carries them. `create_imported_session` checks the link in the same transaction (`check_import_link`): the parent exists, has the same workspace and project, is not a child, and the trigger fits. The insert has `parent_session_id`, so the `child_count` triggers run.
- `parentSession`: `ImportOp::Commit` has a new optional field `parent_session_file`. The server sends the installed file of the parent for a side chat and a fork. The runner checks that the path is a `.jsonl` file directly in its session directory (no link, no `..`), and writes it as `parentSession`. Without the field it removes `parentSession`, as before.
- Archive: a delegate or side chat of an archived parent is archived too, with a warning (Perry has no active child of an archived parent). A fork has its own state. An archived child of an active parent stays archived and is not counted.
- Rollback: reverse order, so children go first. A row that is gone (`NotFound`) counts as removed. A row that cannot be deleted stays with its files and worktree, and so do its parents.
- After the run, the route reads all rows again. The insert of a child changes the row of its parent (`child_count`, `rev`), so the published parent was old (finding of the review). A row that is gone means a delete during the import: the route rolls back and answers 409.
- Docs: `docs/import-format.md` section 6 (new 6.1 with the table of kinds), section 4.8 (a copied line cannot hold a reference), section 7, and `docs/design.md`.
- Tests: 14 new route tests with the fake runner (links, cwd, worktrees, parent files, fork of a fork, side chat of a fork, archive cases, child identity, rollback after a child failure, flattened delegates with `t3-link-` calls at the end of the parent file, a large parent copied by two forks, attachment references in a copied part). One DB test for the links and the counts. Two runner unit tests and one protocol wire test for `parent_session_file`.
- Codex plan and review: I used both. The review found 2 problems (the stale parent row and a delete during the import). Both are fixed.

Cases of the converter (message of the orchestrator):

1. A flattened delegate whose call and result are at the end of the parent file: accepted, tested.
2. A fork of a fork: accepted, tested. Each fork has its own worktree and `forked_from` points to its direct parent.
3. A fork or side chat of a delegate, written as a plain delegate of the root: accepted, tested (two delegates of one root).
4. **Conflict with the spec.** A fork or side chat copies the lines of the parent byte for byte (spec 4.5), and a reference can only name the thread of its own file (spec 4.8). So a copied line with an attachment reference is refused (`invalid_attachment_ref`). A copied line that differs between the files is refused too (`invalid_fork`). I kept the spec. The converter must write the text note in the parent file as well, or leave the attachment out of the copied part. Both cases and the valid case are in a test. I added a note to section 4.8.
5. `source_id` of children: the same rule as for roots. Tested.
6. Large bundles: the limit is for the whole bundle (256 MiB). The route streams each file in 4 MiB chunks, so memory stays small. A test copies a 6 MiB parent into two forks and checks the offsets.

Checks: `scripts/check-all.sh` on macOS: all 9 steps ok (the first two runs failed on test code that built `ImportOp::Commit` and on one clippy hint; both are fixed). No flaky test failed.

The change also touches `crates/perry-protocol/` (the new field), `crates/perry-server/src/db/` (the link) and `docs/`, beyond the paths of the header. There is no migration: the columns exist.

What I did not do:

- No capability check for an old runner that has `import_session` but not `parent_session_file`. Such a runner drops `parentSession` and the child still works (pi does not need it to resume). The runner and the server of one release have both.
- No lock of the parent session during the import (the plan of codex asked for it). The import holds the lock of the workspace import. The check of the link in the transaction and the read after the run catch an archive or delete of a parent during the import. A test for that race is not possible with the fake runner.
- A fork does not store `fork_entry_id` (the fork route does not either).
- No link of a child to a session of an earlier import.
- No live check with pi: a side chat or a delegate that resumes an imported file.

What the orchestrator must check:

- Run `scripts/check-all.sh` on Linux and Windows. I ran it on macOS only (no `run_on` tool).
- Read section 6.1 and the note in section 4.8 of `docs/import-format.md`.
- Decide on the spec conflict of case 4 (keep the spec, or allow a reference in a copied part).
- Decide if the archived-child rule is right (archive the child, not refuse the bundle).

What the user must test:

- Import a real bundle with a delegate and a side chat. Open the root: it must show 2 children.
- Send a prompt to the side chat and to the delegate, and check that pi continues from the imported history (needs a live pi).
- Import the same bundle again: 409.

### Orchestrator checks after the merge

- `scripts/check-all.sh` on Linux (a dev executor, with mise): all 10 steps ok.
- `scripts/check-all.sh` on Windows: all 9 steps ok.
- macOS: the child run on the branch passed.
- Open decision for the user: allow a reference to the attachment of the parent in the copied part of a fork (recommended), or keep the spec.

## Follow-ups

- A cleanup job for installed files and attachment directories without a row (from WI-129, still open).
- A `#[ignore]` live test that starts pi on an imported side chat file (`PERRY_PI_BIN`).
- A runner capability flag, if a runner can be older than the server by a version.
- A client for the route in `perry-client-core` and the "Import" action in the UI.
