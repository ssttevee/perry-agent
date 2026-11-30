# WI-072: Backend: thread links, read_thread, merge back as a link

- Status: done
- Wave: 19
- Depends on: —
- Path: `crates/perry-server`, `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-client-core`, `docker/runner/pi/perry/`, `ui/fixture`, small UI changes (the merge back chip)
- Branch: ssttevee/thread-links-read-thread

## Goal

Add thread links and one general read tool, and make merge back a link. See `docs/design-v5.md` section 7.

## Scope

- Links (section 7.1): `links: [session_id]` in the prompt and create session requests; checks (same workspace, the user can view, archived targets permitted); table `session_links` (migration `0014`); delivery with the `before_agent_start` hook as a custom message `perry-thread-links` with a delivery id and the WI-066 recovery rules; the links on `Session` (or a `GET /sessions/{s}/links` route).
- `read_thread` (section 7.2): list mode and read mode; the readable set (parent chain, children, linked threads, parents of linked side chats); the runner checks the readable set and does not trust the model; registered for all Perry sessions; `read_main_session` stays as an alias for side chats. Archived threads are readable (their pi session files stay; WI-071 checks that).
- Merge back (section 7.3): remove the pending merge state and routes (`merge-back`, `pending-merge`, `Session.pending_merge`, the `perry-merge-back` hook path). Keep the `session_merges` table. Old `perry-merge-back` messages still show in the transcript. The side chat "Merge back" button in the UI now only needs a client action that adds a link chip; WI-075 adds the chip UI. In this item, change the button to call a store action that keeps a pending link for the parent draft (client state only), and remove the old pending merge chip.
- The side chat context text names `read_thread` with `thread="parent"`.
- Check with a real pi 1.7.0 in the `perry-runner:dev` image that the custom message and the tool work, and write the result in the log.

## Acceptance criteria

- Server tests: links to the same workspace work; a link to another workspace gets 400; a viewer cannot link a thread that they cannot view; the delivery marks the links delivered; recovery after a restart does not send them twice.
- Runner and extension tests: list mode; read of the parent, a child and a linked thread; a read of a thread outside the set fails; paging.
- A live check on the local stack: link thread A to a prompt in thread B, ask pi in B what A said, and pi answers from A (the `strata` model).
- `scripts/check-all.sh` passes.

## Log

### Plan (codex gpt-6.1-terra, high, role design)

- Write the delivery record and the link rows under the session lock before the pi RPC, with a delivery id for each prompt. The pair `(session, target)` stays unique. Mark the delivery by id and session from the event or from the transcript.
- Compute the readable set at each `read_thread` call. The runner asks the server (`RunnerRequest::ReadableThreads`), checks the target against the answer and fails closed.
- Register `read_thread` once, in its own extension part. `read_main_session` stays for side chats and is a separate tool name.
- A normal prompt can become a follow-up while pi is busy, so the runner slot stays until the matching `agent_start`, as in WI-066. Steer and follow-up carry no links.
- Order: protocol and storage, server, runner and extension, client and fixture, checks.

### Pi facts (pi 1.7.0 in `perry-runner:dev`, a mock OpenAI-compatible model, offline)

- I ran a real pi in RPC mode with the new extension directory mounted (`docker run -v .../docker/runner/pi/perry:/ext`), a mock loopback server and a mock LLM (script: `scratchpad/picheck/check.mjs` of this session, not in the repo).
- The hook `before_agent_start` returned the custom message `perry-thread-links`. The event `message_end` had `message.role` `custom`, `customType` and `details.delivery_id`. The LLM request had the links text as a second `user` message after the prompt.
- Tools: `read_thread` was registered once for a main session (`read, bash, edit, write, delegate, read_thread`). For a side chat the tools were `read, bash, edit, write, read_main_session, read_thread`. Two `before_agent_start` handlers (side chat context and links) work: pi collects the messages of all handlers.
- The model called `read_thread` with no arguments (list), with a linked id (the page text came back) and with an id outside the set (a tool error with the reason `this session cannot read that thread`).

### Review (codex gpt-6.1-terra, high, role review)

Fixed:

- P2: a refused repeat link deleted the row that an earlier accepted prompt made, so the link left the readable set. `put_links` now returns the old rows, and `drop_links_of_delivery` puts them back. Test: `a_refused_repeat_link_keeps_the_link_that_was_accepted_before` and the db test.
- P2: a failed start (`ensure_started`) left the links of a prompt that never reached pi. `send_prompt_with` now drops the delivery in this case. Test: `a_start_that_fails_leaves_no_links`.

Not changed: none open.

### Done

- Protocol: `Session.links` (`SessionLink {id, title, kind, archived}`), `links` in `PromptRequest`, `CreateSessionRequest` and `CreateChatRequest`, `THREAD_LINKS_COMMAND_KEY`, `THREAD_LINKS_CUSTOM_TYPE`, `ThreadLinksContext`, `ThreadInfo`, `RunnerRequest::ReadableThreads` and `RunnerResponse::ReadableThreads`. Removed: `Session.pending_merge`, `PendingMerge`, `MergeBackContext` and the merge constants. The protocol versions are unchanged (new fields default; the runner request is new, so the server and the runner image must be updated together, as in earlier items).
- Server: migration `0014` (`session_links`), `db/links.rs`, `api/links.rs` (checks, delivery, marks, reconcile, readable set). `merge_back.rs`, `db/merges.rs` and the merge back routes are gone. The table `session_merges` stays. Links go with a normal prompt only (400 for steer and follow-up, because `before_agent_start` does not run for them).
- Runner: `merge.rs` became `links.rs` (the same slot, now for thread links); the loopback route is `GET /context/links`. New routes `GET /threads` and `GET /threads/{id|parent}/entries`. The side chat context text names `read_thread` with `thread="parent"`.
- Extension: `merge.ts` became `links.ts`; new `threads.ts` (`read_thread`); `side-chat.ts` keeps `read_main_session` as an alias.
- Client core: `ClientStore::add_pending_link`, `remove_pending_link`, `pending_links`, `clear_sent_links`, `send_prompt_with_links`, `send_prompt_with_pending_links`. The merge back calls are gone. The pending links are client state (notify with `Change::SessionView`).
- Fixture: `merge.rs` became `links.rs` (the rules of the server, `Session.links`, the `perry-thread-links` message at the next run).
- UI: "Merge back" in a side chat tab adds a pending link for the parent and opens the parent. The old pending merge chip, the 409 rules and the notice logic are removed. The prompt send in the pane uses `send_prompt_with_pending_links`, so the link reaches the server. The row title for `perry-thread-links` is "Linked threads". Old `perry-merge-back` rows still show.
- Docs: `docs/design.md` (data model, section 9.2.3, API outline), the protocol README, the runner image README.
- Tests: server `tests/links.rs` (10) and the db test for `0014`; runner `tests/threads.rs` (4) and `tests/links.rs` (4, the old slot tests) and the unit tests of the slot; extension `links.test.mjs`, `threads.test.mjs` and the changed side chat and index tests (25 pass); protocol wire test; client core test; fixture test; UI tests (`side_chat_v2_tests.rs`).

### How I checked it

- `scripts/check-all.sh` passes after the merge of `main` (root and `ui/`: fmt, clippy, tests, wasm check). One run of the UI test `alt_enter_steers_and_clear_brings_the_queue_back` timed out (1 of 5 reruns, 0 of 2 full runs after); it waits for a follow-up call and does not depend on links. It looks like a timing flake. `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test` for the root workspace; the same in `ui/`; `node --test docker/runner/pi/perry/*.test.mjs`; the real pi check above.
- Five db migration tests (0010, 0012 and others) failed in some runs, also on `main` (3 of 8 runs in a clean worktree of `main`). The cause: a pooled connection that was used before an `ALTER TABLE` keeps the old column list of a prepared `SELECT *` (`index out of bounds` in sqlx). A server start uses new connections, so production is not affected. I fixed the tests: after the staged `old.run`, they close the pool and open the database again (8 of 8 runs pass).

### What the orchestrator must check on the local stack (strata model)

1. Build the server and the runner image from this branch and recreate the runner. The old runner image does not know `ReadableThreads`.
2. Make thread A (a chat) and ask it for a code name ("Choose a code name and tell me it"). Make thread B (a chat in the same workspace).
3. Add a link from B to A. There is no UI chip yet (WI-075). Use the API: `POST /sessions/{B}/prompt` with `{"text": "What code name did thread A choose? Use the read_thread tool.", "behavior": "prompt", "links": ["<A id>"]}`.
4. `GET /sessions/{B}` shows `links: [{id: A, ...}]`. `GET /sessions/{B}/entries` has a `custom_message` entry `perry-thread-links` with `details.delivery_id`. `sqlite3 perry.db 'select target_session_id, delivery_id, delivered_at from session_links'` shows `delivered_at` set.
5. pi in B calls `read_thread` (with `thread=<A id>`) and answers with the code name of A.
6. Ask B to call `read_thread` with no arguments: the list has A as `linked by the user`. Ask it to read a thread that is not linked (use any other id): the tool result is an error.
7. Archive A (`PATCH /sessions/{A}` with `archived: true`). Ask B again: B can still read A.
8. A side chat: start a side chat of B, ask "what is the main session doing?". It can use `read_thread` with `thread="parent"` and `read_main_session`.
9. Restart the runner container, then send a prompt in B with the same link: the message shows once for the new prompt (the extension forgets the id at `agent_settled`; the server writes a new delivery id).

### Not done or different from the design

- No link chip in the prompt box and no "add thread link" button (WI-075). The only UI is "Merge back", which keeps a pending link in the client store without a visible chip. A user cannot see or remove it until WI-075.
- Links work with a normal prompt only. A steer or a follow-up with links gets 400. The UI sends steer and follow-up without links, and the pending links stay for the next normal prompt.
- The links of a prompt in the create session flow are checked before the session is made. The first prompt then carries them.
- The readable set uses the stored links without a new check of the view right of the later reader. The link was checked against the view right of the user who sent the prompt. Rights in Perry are for the whole workspace, and a link must be in the same workspace, so this adds no new access inside the workspace.
- `Session.links` is a field (not a separate route). The server builds it in `session_view`, with one query for the rows and one for each target.
- A fork (`POST /sessions/{s}/fork`) does not copy the links.
- The delivery mark does not clear rows when a session is stopped: an unconfirmed row stays with `delivered_at` NULL. It is only information.

### Orchestrator live check (2026-11-30)

Local stack (LAN URL), from `main` (7a9dadc), model `strata`/`iq3_s`: a prompt in chat "WI-063 check" with `links: [Gen Z Hamlet]`. The transcript has the `perry-thread-links` custom message, then pi called `read_thread {thread: <id>}`, got the saved transcript of "Gen Z Hamlet", and answered "It rewrote Shakespeare's Hamlet as a Gen Z–speak version". `Session.links` lists the link. Pass.

## Follow-ups

- WI-075: the link chip in the prompt box, "Add thread link", and a view of `ClientStore::pending_links` (the store notifies with `Change::SessionView`). Show `Session.links` in the thread details. Remove a pending link with `remove_pending_link`.
- WI-076: show the `perry-thread-links` message as a row with the links (`details.links`). The row title "Linked threads" is only a placeholder.
- Allow links on a steer or follow-up (the extension can add the message at the next `before_agent_start`; the runner slot would need to survive until then).
- `read_thread` reads the whole transcript of the target for each call (like `read_main_session`). A cache can help for long threads.
- Delegates: the `delegate` tool has no read of a child result that is separate from its own wait. No change was needed.
