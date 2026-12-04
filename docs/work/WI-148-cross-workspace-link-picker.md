# WI-148: Thread links across workspaces: link picker and chips

- Status: done
- Wave: 48
- Depends on: – (the contract is `docs/design-v9.md` section 10)
- Path: `crates/perry-client-core` (the session lists of linked workspaces, the pending links), `crates/perry-protocol` (the optional fields of a link entry, shared with WI-147), the link picker of the prompt box and the link chips in `ui/perry-ui` (`views/draft.rs`, `views/prompt_popover*`, the session header or transcript where `Session.links` shows)
- Branch: `ssttevee/cross-workspace-link-picker`

## Goal

Implement section 10.4 of `docs/design-v9.md`: the link picker lists the threads of the linked workspaces too, and a chip of such a link names the workspace.

## Scope

1. Client core: load the links of the workspace (`GET /workspaces/{ws}/links`, from WI-144) and the session list of each linked workspace where the user can view it. Refresh them on `workspace_links_changed`.
2. The link picker: the own workspace first, then one group for each linked workspace, with the same search and keys as now.
3. A pending link and a stored link (`Session.links`) of a target in another workspace show "<workspace> / <title>". Use the optional fields `workspace_id` and `workspace_name` (section 10.2). Add them to the link entry type in `perry-protocol` if WI-147 has not done it yet (optional fields, `#[serde(default, skip_serializing_if = "Option::is_none")]`).
4. A click on such a chip opens the thread if the client can show it.
5. An old server: a 404 for the links route gives no linked groups; a 400 `not_linked` on send shows the server text.
6. Tests with the fixture server: the groups in the picker, a pending cross link, the chip text, the event refresh, the old server.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

What I did:

- Protocol: `SessionLink` has the optional fields `workspace_id` and `workspace_name` (`crates/perry-protocol/src/model.rs`, marked "WI-147 / WI-148"). WI-147 can reuse them. A test covers an old payload.
- Server: only one change. The struct literal in `crates/perry-server/src/api/links.rs` sets both fields to `None`, so the crate builds. WI-147 must fill them.
- Client core (`linked.rs`): `refresh_linked_workspaces` loads the links and the session list of each linked workspace. The lists stay apart from the session lists of the store, so the sidebar does not change. A 404 on the links route gives no groups. A 403 or 404 on a session list gives no group for that workspace. A newer load wins over an older one (ticket).
- Refresh: the picker loads the groups when it opens. After the first load, the event `workspace_links_changed` and a local link change load them again. Before the first load, no request goes out, so an old server sees no extra traffic.
- Pending links (`links.rs`): the store keeps the workspace of each target (`PendingLink`, `add_pending_link_in`, `pending_link_entries`). `add_pending_link` and `pending_links` work as before. The request carries the ids only.
- UI: the picker shows the own workspace first, then one group for each linked workspace, with headings when a linked group has a match. The keys move over the thread rows of all groups. A pending chip of another workspace shows "<workspace> / <title>" and a click opens the thread if the client has it. The transcript row `perry-thread-links` does the same with `details.links[].workspace_*`. The draft keeps the workspace of a link and hands it to the session on a failed first prompt.
- Tests: client core (groups, old server, forbidden workspace, event refresh, pending link), UI unit tests (groups, search, skip, label, parse) and headless UI tests with the fixture (`views/cross_link_tests.rs`). The fixture got `add_session_in`, `set_workspace_forbidden`, `workspace_id`, the rule of design v9 section 10.1 for a link target in another workspace (`not_linked`) and the workspace fields on link entries. The fake server of the client core got the links route.

What I did not do:

- `Session.links` has no chip view in the UI today (only the transcript row). I changed that row only.
- A click on a chip in the draft does nothing (a draft is not a session).
- The project names of a linked workspace load best effort. A user who cannot list the projects gets no names for that group.
- No change in server, runner or extension code (WI-147 and WI-146).

Decisions:

- The linked sessions are not put in the store session lists. Reason: the sidebar must not show them, and a refresh must not race with `session_updated`.
- The own workspace group has a heading only when a linked group has a match.
- A click on a chip of another workspace works only when the thread is in the snapshot ("if the client can show it"). Else the chip is plain text.

### Orchestrator checks after the merge

- `main` at `417c3cba` (WI-145 to WI-148 and WI-151 merged): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- WI-147: fill `workspace_id` and `workspace_name` in `Session.links` and in `perry_thread_links` for a target in another workspace, and answer 400 `not_linked`.
- Open decision: add a view of `Session.links` (for example in the session header), and let a chip in the draft open a thread. Both were out of scope here.
- The HTTP client has no request timeout, so a stalled request blocks a linked-group refresh (the session lists have the same risk). Fix it in the shared client.
