# WI-071: Backend: final archive, branch list, file attachments

- Status: in-progress
- Wave: 19
- Depends on: —
- Path: `crates/perry-server`, `crates/perry-runner`, `crates/perry-git`, `crates/perry-protocol`, `crates/perry-client-core`, `ui/fixture`, small UI changes (remove "Restore")
- Branch: ssttevee/archive-branches-files

## Goal

Make an archive final, add a branch list API and add file attachments for any file type. See `docs/design-v5.md` sections 6 and 8.

## Scope

- Final archive (section 6): `archived: false` gets `409` with code `archived_final`; remove `unarchive` and its tests (keep tests that show the 409). Cascade to children at all depths. A worktree is removed only when no other thread that is not archived uses it. Check that the runner keeps the pi session files of archived sessions. Remove "Restore" from the UI (the session header and the More menu in `session/parity_view.rs`, and the sidebar if it has it) with minimal changes, because WI-073 rewrites the header later.
- Branch list: runner `GitOp` (or a new request) that lists local and remote-tracking branches of a project repo, with an optional filter text and a limit (50). REST `GET /projects/{p}/branches?q=&limit=` (`View`). Client core call.
- File attachments: `POST /workspaces/{ws}/attachments` (`Edit`) with the file body, `name` and `mime` (raw body with query fields, or multipart; decide in the plan). Size limit 25 MB per file (a server setting). The runner stores the file outside all worktrees (for example `<ws root>/.perry/attachments/<id>/<name>`) where the pi process can read it. Answer `{id, name, size, mime, path}`.
  - The prompt and create session requests get `attachments: [id]`. The server checks that the ids are in the same workspace, and adds a short block to the prompt text that pi gets: "Attached files:" and one line for each file (path, name, size, mime). Store the attachment metadata with the prompt, so that the transcript can show file chips (the UI item WI-076 shows them; give it a field on the user message).
  - Clean up: the archive or delete of a session does not delete attachments that other sessions use; a later item can add a cleanup timer (write it as a follow-up).
- Model input types: if the model list does not say whether a model takes images (`input`), add it (pi `--list-models` or `get_available_models` has `input`). WI-075 uses it.
- The UI fixture answers the new routes.

## Acceptance criteria

- Server tests: the 409 on restore; the cascade at depth 2; two threads on one worktree (the first archive keeps the worktree, the second removes it); the branch list with a filter; an upload, a prompt with the attachment (the runner gets the text block), an id from another workspace gets 400 or 404.
- Runner tests with a temp git repo for the branch list and the attachment store.
- A live check on the local stack: upload a text file, send a prompt that asks pi to read it, and pi reads it (the `strata` model).
- `scripts/check-all.sh` passes.

## Log

## Follow-ups
