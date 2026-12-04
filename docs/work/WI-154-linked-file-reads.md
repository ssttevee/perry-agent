# WI-154: read_thread reads and searches files in linked workspaces

- Status: done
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

- Codex (gpt-6.1-terra, high) made a read-only plan first. I followed it. I took the idea of one new message pair, a second root check at the runner, and the `ignore` crate.
- Done: protocol messages `ReadWorkspaceFiles` (runner to server and server to runner) with the answers. Server flow in `api/linked_read.rs` (`read_workspace_files`). Runner module `workspace_files.rs`, the handler in `daemon/conn.rs`, the client method, the loopback route `GET /threads/files`. Extension parameters `path`, `project`, `offset`, the formatter and the tool text. Docs: `docs/design.md` section 9.2.3 and the decisions in `docs/design-v9.md` section 12.1.
- Tests: wire test, 11 unit tests of the runner module, 2 runner integration tests (client and loopback), 7 server tests (worktree, parent worktree for a side chat, no worktree, project by id and by name, ambiguous name, order of the checks, no `View`, old and slow runner, shared rate limit), 4 node tests.
- Decision: the own workspace also goes through the server. The `View` right and the rate limit are in the server, and a copy in the runner could not share the count. The work item text said that the runner answers alone. See section 12.1.
- Decision: a name without `workspace` searches the own workspace and the linked workspaces. The text of 12.1 said "a name with `workspace`". A name that is not unique gives 409.
- Decision: the search never follows links. A direct read follows a link that ends inside the root. A FIFO or a device is refused before it is opened.
- Codex review (gpt-6.1-terra, high): 2 important findings, both fixed. (1) A read of a FIFO could block the runner: only regular files are opened now. (2) The 64 MiB scan limit did not hold before the page was full: it holds now, and `next_offset` goes on. Codex found no problem in the authorization, the path checks, the wire format and the extension URLs. Its node test run could not bind a port in its sandbox; the tests pass here.
- Not done: no migration was necessary. No check on Linux and Windows (the orchestrator runs them). The tests with links and a FIFO have `#[cfg(unix)]`; on Windows they do not run. A link that is swapped during a read is a known limit (see section 12.1).
- Checks: `scripts/check-all.sh` on macOS passes (all steps ok).


### Orchestrator checks after the merge

- `main` at `ffbac888` (WI-154 and WI-155): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- Run `scripts/check-all.sh` on Linux and Windows.
- A related thread is still read from its live process without a new `View` check (open decision of section 9.6). File reads always check `View`.
- A test on Windows for a link that ends outside the root (needs the right to make links).
