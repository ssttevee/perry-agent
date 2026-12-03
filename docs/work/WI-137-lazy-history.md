# WI-137: Load the history of a session lazily

- Status: in-progress
- Wave: 45
- Depends on: 136
- Path: `crates/perry-client-core/src/actor.rs`, `crates/perry-client-core/src/http.rs`, `crates/perry-client-core/src/cache.rs`, the session view in `ui/perry-ui`, `crates/perry-runner/src/daemon/entries_page.rs`
- Branch: `ssttevee/lazy-history`

## Goal

WI-136 pages `get_entries` by size, newest first, but `ApiClient::entries` loads all pages and joins them. So the client still loads the full history and keeps it in memory and in the cache. A session with a file of 59 MB (an imported thread) loads slowly, and each page request makes pi build the full answer again.

## Scope

1. The client loads only the newest page when it opens a session. It loads older pages when the user scrolls to the top of the transcript.
2. The session view gets a prepend operation that keeps the live events, the `last_seq` baseline and the identity of the messages (design section 9.2: replayed events apply by message identity).
3. A reload after a gap loads the newest page again, not all pages.
4. The local cache keeps only the loaded pages, or only the newest page. Decide and write the reason.
5. The runner caches the parsed answer of pi between the page requests of one read, so that pi builds the answer one time (WI-136 follow-up). Limit the memory of the cache and drop it after a short time.
6. Handle `perry_event_too_large` in the client: one reload, and no loop after the replay of the same event (WI-136 follow-up).
7. Tests: the view with a prepend of older pages during live events, the reload after a gap, the scroll trigger, the runner cache.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- The imported root session (59 MB file) opens fast on the live server, and older pages load on scroll.

## Log
