# WI-146: Read and search across linked workspaces

- Status: done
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

### What I did

- Protocol (`perry-protocol/src/runner.rs`): `ReadLinkedThread` and `SearchThreads` (runner to server), `ReadThreadFile` and `SearchThreadFiles` (server to runner), their answers and the types of a hit and a note. All are additive. A wire test covers each message.
- Runner: `thread_search.rs` (the query parser, the fold, the match and the snippet, no I/O), `daemon/thread_ops.rs` (reads and searches session files, only inside the session directory, with a 3.5 s budget), the client methods and the two loopback changes: `GET /threads/{id}/entries` asks the server for an id that is not in the readable set, and `GET /threads/search` is new. `side_chat::items_of` is now shared, so the position of a hit is the position of a read.
- Server: `api/linked_read.rs` (the checks in order, the rate limit, the fan-out with a 5 s limit for each workspace, the notes), the trait methods, the pool implementation and the fake runner. No change to the database or to how a transaction starts. `workspace_links.rs` gives a helper for the acting user (`acting_user`).
- Extension: `read_thread` has the new parameters `query` and `workspace` (search mode), shows the workspace of a linked thread, and has a short description of the three modes. No new tool.
- Docs: `docs/design.md` sections 9.2.3 and 9.3.1, and `docs/design-v9.md` section 9.5 (all decisions).
- Tests: 15 runner unit tests (query rules, accents, phrases, positions against `read_page`, what is searched, the 20,000 character cut, snippets, ordering, path escape, the time budget), 8 loopback and file tests in `perry-runner/tests/threads.rs`, 16 server tests in `perry-server/tests/linked_read.rs`, 3 limiter unit tests, 6 new extension tests and one wire test.

### What I did not do

- The live check of the acceptance criteria (a Perry session finds and reads a passage of a Fabrum session on the live server). The orchestrator runs it after the merge.
- The checks on Linux and Windows. The orchestrator runs them after the merge.
- A deterministic test of the time budget in the middle of a large file. The test with a zero budget covers the stop between files and the `incomplete` flag.
- A test of the note `only the newest sessions were searched` (it needs more than 300 sessions).

### Decisions

- Search is a mode of `read_thread` (decision of the user). The model has no second tool.
- The own search covers only the readable set of the asking session, archived threads too. A code review found that a hit in another own session cannot be opened by `read_thread`. This is the safe choice, but it makes the own search small. See the open decision in the follow-ups.
- A read of a linked thread uses the right `View` (not `UseSessions`) and reads the file, not a live process. A running target can miss its newest items, and the text says so.
- The rate limit is in the memory of the server (30 reads and searches in 60 seconds for each asking session). A restart clears it. No database change was needed.
- The server checks the query with the parser of the runner, so a bad query fails also when no file is searched.
- A search over many workspaces skips a workspace without the `View` right and adds a note. A search of one named thread without the right fails with 403.
- Review by Codex (`gpt-6.1-terra`, high): 4 findings in the first review (own hits that `read_thread` cannot open; the time budget only between files; sessions without a file used up the row limit; a bad query passed for an empty scope), all fixed. The second review found that the JSON parse blocked a worker inside a file: fixed with `spawn_blocking`.
- The runner test fixture of `perry-runner/tests/threads.rs` now answers the new requests. A thread outside the readable set is no longer refused by the runner alone: the server decides, and it refuses.

### Orchestrator checks after the merge

- `main` at `417c3cba` (WI-145 to WI-148 and WI-151 merged): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- Open decision for the user: allow `read_thread` (and so the own search) for all sessions of the own workspace that the user can view. Today the readable set limits the model to its parent chain, its children and the linked threads (`docs/design.md` section 9.2.3).
- WI-147 (thread links across workspaces) uses the read path of this item. Its readable set must pass `ReadLinkedThread` for such a target, or add it to `ReadableThreads`.
- A search index or a cache of parsed files, if the search of large workspaces is too slow. Today each search reads the files of the workspace (at most 300 sessions) and stops after 3.5 s.
- Move the rate limit to the database if more than one server process runs.
- The clients can show a hit of the search with a link to the thread. No client work is planned yet.

