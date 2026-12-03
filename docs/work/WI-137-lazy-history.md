# WI-137: Load the history of a session lazily

- Status: done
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

### What I did

- Client core: the actor loads only the newest page (`entries_page`). The view has the cursor of the next older page (`older_before`), a loading flag, a failed flag and a load counter (`history_gen`). `ClientStore::load_older_entries` loads one older page and calls `SessionView::prepend_entries`. A result of a request that started before a reload is dropped (the counter differs). `ApiClient::entries` (the call that joined all pages) is removed, so no code path joins all pages. `refresh_entry_ids` reads the newest page only, and `adopt_entry_ids` matches from the end of the lists.
- Prepend: the new messages go before the old ones. The live state stays (streaming message, tools, queue, `last_seq`, parity). The index `bash_answer` moves by the number of new messages. A replayed event applies by identity against all loaded messages, so it cannot make a duplicate. The entry ids of user messages follow the active branch from the point where the newer page left it. An older page after the root of the active chain gets no entry ids.
- Side chats: the fork cut works for one page. A page that has the fork entry ends the history (no older page). A page without it is whole.
- Gap and new epoch: the reload loads the newest page again and the older pages that the user loaded go. The user loads them again by scrolling.
- `perry_event_too_large`: the client reloads once for a `seq` above the last one that caused a reload in the epoch. The replay of the same event does not reload again. A new epoch resets the mark.
- UI: the list keeps following the end, so the newest message shows at once. A scroll handler loads the next older page when one of the first 3 rows is in view. A bar above the list shows "Load earlier messages", "Loading earlier messages…" or the error with a retry on a click. After a prepend the list keeps the position. When the top row was one of the replaced rows (a turn that continues on the older page), the list shows the last new row.
- Runner: `EntriesCache` in `entries_page.rs`. The first page request (no `before`) asks pi and fills the cache. Older page requests read from it, and only the page is copied. The cache serves an answer only while it is younger than 30 s, the epoch and `last_seq` of the event stream are the same as at the fill, and no command that can change the history ran. The commands `get_*` keep the cache. A drop counter stops a read that started before a drop from filling the cache. A timer drops an expired answer when the cache is idle. The memory is bounded: one answer for each session and 128 MiB of JSON in total (the least recently used goes first). An answer over the limit is not cached.
- Wire: no change. An old server or runner sends all entries without `paged`, and the client takes this as the complete history. An old client keeps working with the new runner and server.
- Fixture server of the UI: `set_entries_page_size` makes it page the entries.
- Design section 9.2 has the new rules.

### What the cache keeps, and why

- The local cache (`cache.rs`) keeps the newest 200 messages of the view, and no cursor. Older pages that the user loaded are not saved: the cache is a preview for the first paint, and the newest page replaces it when the entries load. A cursor from a cache of messages cannot prove a page boundary, and a small cache keeps the storage small for a session with 6428 entries.
- The runner cache keeps the parsed pi answer for 30 s, so one read of 15 pages makes pi build the answer one time (before: 15 times, 7.2 s).

### What I did not do

- No test on Linux and Windows (the orchestrator runs them) and no live check on the 59 MB session.
- The scroll trigger uses the rows in view before the wheel step (the list gives them to the handler). A user who stops exactly at the top has to scroll one more step or click the bar. Keyboard scrolling does not trigger a load. The bar is the fallback.
- A gap reload drops the older pages that were loaded (decision above). I did not keep them with an overlap check.
- One entry over 15 MiB still cannot load (WI-136 follow-up, unchanged).
- The parsed answer of pi in the runner takes more memory than its JSON size. The limit counts the JSON size.

### Decisions

- A reload does not keep older pages: it is simple and correct, and the user gets the newest page at once.
- The cache check uses `last_seq` and the epoch, not only a timer, so that an answer is never older than the events that the client has.

### Review (Codex, gpt-6.1-terra, high)

- A history-changing command could drop the cache while a first-page read was in flight, and the read then filled the cache with the old answer: fixed with a drop counter (`drops`, checked in `put`), with a test. The commands of one session also run one at a time under the session lock, so this needed an unlucky order, but the counter makes it safe.
- An older page after the root of the active chain could get active entry ids (forkable messages on an abandoned branch): fixed (no ids when the chain has reached its root), with a test.
- An expired answer stayed in memory while the cache was idle: fixed with a sweep timer after each fill, with a test of `sweep`.

### Checks

- `scripts/check-all.sh` on macOS: all 9 steps ok (the final run, at `d39c27f4`). In one run the test `a_too_large_event_is_replaced_and_a_replay_does_not_close_the_link` (WI-136) failed one time with `ResetWithoutClosingHandshake` while the machine was busy, and passed in 25 of 25 reruns on this branch and 25 of 25 on the code of main. It is a rare timing flake of that test (WI-136 code, not changed here).

### Orchestrator checks after the merge

- `scripts/check-all.sh` on Linux (a dev executor): all 10 steps ok.
- `scripts/check-all.sh` on Windows: all 9 steps ok.
- macOS: the child run on the branch (the same code) passed.

### Live check (2026-12-03, `0.0.2-dev.7`)

- The images went to the server host as a stream (`ssh host 'gunzip -c | docker load' < file`), and the update with `POST /admin/update` finished in about 10 s.
- The root session of the import (59 MB file): the first page (1471 entries, 4.2 MB) took 2.2 s, with the start of the workspace container and of pi. The 14 older pages took 0.10 to 0.15 s each from the runner cache (dev.6: about 0.5 s each). All pages: 4.0 s.
- The server log has no lost link, warning or error.

## Follow-ups

- Trigger the load of an older page also from the end of a keyboard scroll and from the scrollbar, and when the top row is reached without a further wheel step.
- Keep the older pages across a gap reload with an entry-id overlap check, so that the scroll position stays.
- Chunked transfer for one entry over 15 MiB (from WI-136).
- A limit on the pi stdout line in the runner, and a streaming parse of `get_entries`, so that a 59 MB answer is not held in memory as a parsed value.
- The server could refuse a too-large message to the runner (from WI-136).
- Flaky test `a_too_large_event_is_replaced_and_a_replay_does_not_close_the_link`: the second raw connection can get a reset while the first one is replaced.

