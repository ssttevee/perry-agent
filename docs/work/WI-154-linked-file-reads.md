# WI-154: read_thread reads and searches files in linked workspaces

- Status: in-progress
- Wave: 50
- Depends on: 146, 151
- Path: `crates/perry-server` (`api/linked_read.rs` and the runner request handling), `crates/perry-runner` (a new file read and search module, the loopback), `crates/perry-protocol` (the new messages), `docker/runner/pi/perry/threads.ts` (parameters and tool text), `docs/design.md` section 9.2.3
- Branch: `ssttevee/linked-file-reads`

## Goal

Implement section 12.1 of `docs/design-v9.md`: `read_thread` with `path` reads a file or lists a directory in the worktree of a thread or in the main checkout of a project, in a linked workspace or in the own workspace. With `path` and `query`, it searches the files.

## Scope

1. Protocol: the runner request (asking runner to server) and the server request (server to the runner of the files), additive and wire compatible. An old runner answers `unsupported`.
2. Server: resolve the root (session worktree, the worktree of the parent for a delegate or side chat, or the project checkout), the checks and the rate limit of section 9.3 and 9.4, the errors of section 12.1.
3. Runner: read, list and search under a root with the path rules of section 12.1 (no `..`, links stay inside, `.gitignore`, binary files, size limits, the 3.5 second stop). Reuse the query parser and fold of `thread_search`.
4. Own workspace: the runner answers without the server.
5. Extension: the parameters `path`, `project`, `offset`, and the tool text. Update the node test.
6. Tests: a file, a directory, `offset` pages, a binary file, a path outside the root (`..` and a link), `.gitignore`, a search with a phrase, a thread without a worktree, a delegate (the parent worktree), a project by name and by id, an ambiguous name, a user without `View`, an old runner, the rate limit.
7. Docs: `docs/design.md` section 9.2.3, and the decisions of the implementation in `docs/design-v9.md` section 12.1.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

## Follow-ups
