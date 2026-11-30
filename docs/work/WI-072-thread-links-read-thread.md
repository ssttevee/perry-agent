# WI-072: Backend: thread links, read_thread, merge back as a link

- Status: in-progress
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

## Follow-ups
