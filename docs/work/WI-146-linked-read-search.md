# WI-146: Read and search across linked workspaces

- Status: in-progress
- Wave: 47
- Depends on: 143
- Path: `docker/runner/pi/perry/threads.ts` (and a part for search), `crates/perry-runner` (the loopback routes, a new file reader and search, the new `ServerToRunner` requests), `crates/perry-protocol/src/runner.rs`, `crates/perry-server` (the readable set, the `RunnerRequest` handlers, the rights, the rate limit), `docs/design.md` section 9.2.3
- Branch: `ssttevee/linked-read-search`

## Goal

Implement section 9 of `docs/design-v9.md`: an agent can read the transcript of a session in a linked workspace with `read_thread`, and search the transcripts of its own and the linked workspaces with the search mode of `read_thread` (the new parameters `query` and `workspace`; decision of the user: no new tool).

## Scope

1. `read_thread` with the id of a session in a linked workspace: the server checks the link and the `View` right of the user (section 9.3), then asks the runner of the other workspace to read the session file (no pi start) and returns the page in the same form, with the workspace named.
2. The search mode of `read_thread` (section 9.2): the server sends the search to the runner of each workspace in scope (in parallel, 5 s limit each) and joins the hits, newest first. The runner searches the session files of its workspace (or the files that the server names), with the query rules of section 9.2, and returns hits with positions that `read_thread` accepts.
3. The rights and the limits of sections 9.3 and 9.4. A runner that does not know the new requests: `unsupported` and a clear tool text.
4. The extension: the parameters `query` and `workspace` of `read_thread`, the linked read, and their tests (fake loopback). No new tool.
5. Tests: the position of a hit matches `read_thread`; the query rules (words, a phrase, case, accents); what is searched and what is not; archived sessions and workspaces; no `View` right; the rate limit; a slow runner; an old runner.
6. Docs: `docs/design.md` section 9.2.3 (the readable set) and the log of decisions in `docs/design-v9.md` section 9.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- On the live server, a Perry session finds and reads a passage of a Fabrum session.

## Log
