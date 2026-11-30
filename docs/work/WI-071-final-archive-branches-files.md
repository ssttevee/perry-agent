# WI-071: Backend: final archive, branch list, file attachments

- Status: done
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

### Plan (codex design child, summary)

- Step 1: final archive. `PATCH archived:false` gets 409 `archived_final` before any other change. Remove `unarchive` and `restore_session`. Cascade at all depths (remove the early return in `open_children`). Count the sessions that use a worktree and remove it only when none does. Forks are separate threads, not children.
- Step 2: `GitOp::ListBranches`, `GET /projects/{p}/branches`, client call, fixture route.
- Step 3: runner stores uploads. Raw body upload, chunks to the runner, temp file then rename, no path from the server.
- Step 4: migration 0013, `attachments` ids in the prompt and create requests, the "Attached files:" block, prompt record with files.
- Step 5: `ModelInfo.input` from pi.

### What I did

- Archive (`api/sessions.rs`, `db/sessions.rs`): `archived: false` gets `409 archived_final`. `unarchive`, `restore_session`, the client `restore_session`, the UI "Restore" (session header and More menu: an archived session now shows no archive action) and the restore tests are gone. `unarchive_session` in the db stays: the archive code uses it to undo a mark when a stop fails. `restored_from` stays in the response type for old clients; it is always empty. The Git op `WorktreeRestore` stays in the protocol and the runner (no destructive change of shared enums); no caller uses it now.
- Cascade: `open_children` no longer stops at a row that has a parent, so children of children are archived too. The API never makes such a child (`children.rs` refuses it); a test sets the parent by SQL. Forks have `forked_from`, not `parent_session_id`, so they stay.
- Worktree: `remove_worktree_if_unused` runs after the state is `stopped`, under one static lock. It keeps the worktree when another session with the same `worktree_id` is not archived, or is archived and not `stopped` yet. The last thread to stop removes it. A child has no `worktree_id`: it is stopped before its parent, so the parent counts for it. `cleanup_done` uses the same rule, so a repeat archive finishes a half-done cleanup.
- pi session files: `supervisor::remove_session` only stops the process and forgets the entry. It does no file operation, so the files stay on the volume. (No test: nothing in the code path touches the files.)
- Branch list: `perry_git::Git::list_branches` (`git for-each-ref`, no fetch; local first; a remote branch with a local twin and `*/HEAD` are left out; case-insensitive filter; limit). `GitOp::ListBranches {repo_path, query, limit}` and `GitResult::Branches {items: [{name, remote}]}`. `GET /projects/{p}/branches?q=&limit=` (`View`, limit 1 to 50, default 50) answers `{items: [{name, remote}]}`. A remote name has its remote in front (`origin/release`). Client: `ApiClient::branches`, `Store::project_branches(server, project, q)`.
- Attachments:
  - `POST /workspaces/{ws}/attachments?name=&mime=` with the raw bytes as the body. Rights: `UseSessions` (editor and owner; a viewer gets 403). It answers 201 `{id, name, size, mime, path}`. The name is cut to its last path part and loses control characters and leading dots (max 200 bytes). The mime is checked (`type/subtype`; parameters are dropped; the default is `application/octet-stream`). Limit: `[api] max_attachment_bytes` (default 25 MiB); a larger body gets 413.
  - The server sends 4 MiB chunks (`ServerToRunner::Attachment {op: AttachmentOp::Put {attachment_id, name, offset, data(base64), last} | Remove}`). The runner (`daemon/attachment_ops.rs`) checks the id (UUID) and the name again, refuses links in the store (`unsafe_path`; `O_NOFOLLOW` on the temp file), writes `<id>/.upload` and renames it to `<ws_root>/.perry/attachments/<id>/<name>` when the last chunk is in. A failed upload sends `Remove`. The row (migration 0013, tables `attachments` and `prompt_attachments`) is stored after the runner is done.
  - `PromptRequest`, `CreateSessionRequest` and `CreateChatRequest` get `attachments: [id]` (at most 10; a repeated id counts once; an unknown id or an id of another workspace gets 404; the create request checks before it makes anything and needs a `prompt`). Pi gets `<text>\n\nAttached files:\n- <path> (name: <name>, <size> bytes, <mime>)` for each file (the block only when the text is empty).
  - The prompt record keeps the same text that pi got (the UI matches it to the user message by text). `GET /sessions/{s}/prompts` items get `attachments: [{id,name,size,mime,path}]` (empty list: no field). **For WI-076:** show chips from `attachments`, and cut the block from the text: it starts at the last `\n\nAttached files:\n` (or is the whole text). `perry_protocol::rest::ATTACHED_FILES_HEADING` has the heading.
  - **For WI-075:** `Store::upload_attachment(server, workspace, name, mime, bytes)` and `Store::send_prompt_with_files(key, text, behavior, images, attachments)`; the create requests have `attachments`. The fixture answers the upload, keeps the files, and returns them with the prompts.
  - The archive or the delete of a session does not remove files (other prompts can use them).
- Model input types: `ModelInfo.input: Vec<String>` (from pi `input`; empty means unknown) and `accepts_images()`. The fixture `fast/*` models take text only.
- `send_prompt_with` has a new `PromptExtras {merge, files}` argument (clippy: too many arguments).
- Config: `docs/perry-server.example.toml` shows `max_attachment_bytes`.

### Review (codex child, role review)

- High: two threads on one worktree that archive at the same time could remove the worktree while the other still runs (both are marked, neither stopped). Fixed: the removal runs after `stopped`, under one lock, and counts an archived session that is not `stopped` as a user. Test: `parallel_archives_of_two_threads_on_one_worktree_remove_it_once`.
- High: the runner store followed symbolic links (a workspace process could point `.perry/attachments`, `<id>` or `.upload` at another place). Fixed: `ensure_dir` checks each directory with `symlink_metadata`; the temp file opens with `O_NOFOLLOW`. Test: `a_link_in_the_store_is_never_followed`.

### What I did not do

- No cleanup timer for attachments (follow-up).
- No UI for attach, branches or file chips (WI-075 and WI-076).
- No live check on the local stack (for the orchestrator, see below).
- The runner can read the file only with the path in the prompt block; pi `read` has no cwd limit, so no change was needed in the pi config. Not tested with a real pi.

### How I checked

- Tests: archive final, cascade at depth 2, shared worktree (one after the other, and in parallel), branch list (git, runner, server, access), upload in chunks (9 MiB), prompt with files (text block, record, first prompt of a create), files of another workspace, 413, runner store tests (chunks, offset, bad names, links), model `input`.
- `GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true scripts/check-all.sh` passes (root and `ui/` workspaces, after the merge of `main`). The fixture test `delegates` needed an update for the final archive.

### Live check for the orchestrator (after the merge, on the local stack)

1. Rebuild the stack from this branch. The runner image needs the new runner (it stores files). Recreate the workspace runner.
2. `curl -sk -X POST -H "Authorization: Bearer <token>" --data-binary @note.txt "https://perry.localhost:9443/api/v1/workspaces/<ws>/attachments?name=note.txt&mime=text/plain"` with a note that has a secret word. Expect 201 and a `path` like `/ws/.perry/attachments/<id>/note.txt`.
3. `POST /sessions/{s}/prompt` with `{"text":"Read the attached file and tell me the secret word.","behavior":"prompt","attachments":["<id>"]}` on a session with the `strata` model. Expect pi to call `read` on the path and to answer with the word.
4. `GET /sessions/{s}/prompts` shows the file in `attachments`.
5. `GET /projects/{p}/branches?q=ma` lists `main`. Archive a thread (`PATCH {"archived":true}`), then `PATCH {"archived":false}` must give 409 `archived_final`.

### Merge of main with WI-072 to WI-077 (second merge)

- `PromptExtras` is now `{links, files}` (merge back is gone in `main`). `send_prompt_with` takes it; the prompt and create requests carry `links` and `attachments`. The store has `send_prompt_with_extras` (links and files), and the two older wrappers `send_prompt_with_links` and `send_prompt_with_files`.
- Migration test lists end with 13, 14. `session/mod.rs` and `parity_view.rs` are the versions of `main` (WI-073). The store keeps the `delete_session` of `main`; `restore_session` is gone.
- The UI test `alt_enter_steers_and_clear_brings_the_queue_back` timed out once in a full run and passes alone (two runs): a load flake, not a change of this item.

### Orchestrator live check (2026-11-30)

Local stack (LAN URL), runner image and server from `main` (7a9dadc), Demo runner recreated, model `strata`/`iq3_s`:

- Upload of `note.txt` (47 bytes) answered 201 with `path` `/ws/.perry/attachments/<id>/note.txt`.
- A prompt with `attachments: [id]` in a chat: pi called `read` on the path, got "The secret word is PELICAN-4417", and answered with the word. `GET /sessions/{s}/prompts` lists the file in `attachments`. Pass.
- `GET /projects/{p}/branches?q=ma` answered `main`. Pass.
- Archive of a test chat, then `PATCH {"archived":false}`: 409 `archived_final`. Pass.

## Follow-ups

- A cleanup timer for attachments that no prompt uses (and for the files of a workspace that goes away).
- WI-075: the attach button for any file (use `upload_attachment`, show the note for models without image input: `ModelInfo::accepts_images`), the base branch popover (`project_branches`).
- WI-076: file chips from `SessionPromptItem.attachments`, and cut the "Attached files:" block from the text.
- The Git op `WorktreeRestore`, `RestoredFrom` and the `restored_from` field of `UpdateSessionResponse` have no use now. Remove them in a later protocol version bump.
- The upload holds the whole file in memory (25 MiB at most). A streaming upload would need a body stream to the runner.
