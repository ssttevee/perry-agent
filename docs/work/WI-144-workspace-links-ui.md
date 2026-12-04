# WI-144: Workspace links: settings page and message label

- Status: done
- Wave: 47
- Depends on: – (the contract is `docs/design-v9.md` sections 3 and 5)
- Path: `crates/perry-client-core` (the link API and the event), `crates/perry-protocol` (the REST types, shared with WI-143), `ui/perry-ui/src/views/settings/` (a new page), the transcript view in `ui/perry-ui`
- Branch: `ssttevee/workspace-links-ui`

## Goal

Implement section 6 of `docs/design-v9.md`: a settings page to link and unlink workspaces, and a label for a message from a linked workspace in the transcript.

## Scope

1. REST types for the routes of section 3 in `perry-protocol` (coordinate: WI-143 works in parallel and may add the same types. Put them in one new module, for example `rest/links.rs` or a block in `rest.rs` with a clear comment, so the merge is easy).
2. Client core: list, create and remove links, and the event of a link change.
3. UI: Settings > workspace > "Linked workspaces": the list, "Link a workspace" (a list of the workspaces where the user is an owner, or all for an admin), "Remove" with a confirm, and the error texts (`self_link`, `already_linked`, a missing right).
4. Transcript: a `custom_message` with the custom type `perry-workspace-message` shows a header "From <workspace> / <session title>" from its `details`. A click on the header opens the sender session if the user can view it. Use the existing custom message rendering.
5. Tests: the client core calls with a fixture server, the page (list, add, remove, errors), the label.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

### What I did

- REST types: new module `crates/perry-protocol/src/workspace_links.rs`. It has `WorkspaceLink`, `LinkedWorkspace`, `CreateWorkspaceLinkRequest`, `WorkspaceMessageDetails`, the error codes `self_link` and `already_linked`, and the custom type constant. The link ID is a `String`.
- Event: a new `ServerMsg::WorkspaceLinksChanged { workspace_id }`. The client also treats each `workspace_updated` as a possible link change. Both give `Change::WorkspaceLinks`. An older client skips the unknown message.
- Client core: `workspace_links`, `create_workspace_link` and `remove_workspace_link` in the HTTP client and in the store. The DELETE call does not decode the body, because the route answers 204.
- UI: the page Workspace > Linked workspaces (`views/settings/workspace_links.rs`). It lists links, offers workspaces to link (owner role, or all for an admin), and removes with a confirm.
- A 404 of the list gives the text "This server does not support linked workspaces. Update the server."
- Transcript: `views/session/workspace_message.rs` draws the header "From <workspace> / <session title>". The live names win over the names in `details`. A click opens the sender if the client has the session in its lists. Bad details give the normal custom look.
- Fixture: link routes, link events, and a message from a linked workspace (a prompt with "workspace message").
- Tests: client core (calls, errors, events), the page (list, rights, link, remove, errors, events, older server), the label (header, click, unknown sender, bad details).

### What I did not do

- No real server routes. WI-143 adds them. The tests use the fixture.
- The page needs the right `manage_members` (owner or admin) to link. A user who is only an owner of the linked workspace can remove a link, as design section 3 says.
- The page does not show `sent_by`.

### Decisions

- A new module in `perry-protocol`, not a block in `rest.rs`, so the merge with WI-143 is easy. WI-143 can use the same types.
- If WI-143 sends only `workspace_updated` for a link change, the page still updates.
- A sender is "viewable" when the session is in the client lists. The server decides at the end: the open call fails for a session that the user cannot see.
- Codex review: one finding (remove rights too narrow) fixed. The second review gave two findings (archive check, fixture default). Both fixed.

### Orchestrator checks after the merge

- WI-143 and WI-144 together (merge commit `a8966ed6`): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok; macOS ok on the branch (the same code).
- Deployed as `0.0.2-dev.14`: the server and both workspace containers run it; `GET /workspaces/{ws}/links` answers 200.
- Open: the live test with two workspaces (a message both ways, a running target, a stopped target).

## Follow-ups

- WI-143: use the types of `perry_protocol::workspace_links`. Send `workspace_links_changed` (or `workspace_updated`) to the members of both workspaces.
- An archived own workspace gives no rights to the page (the general rule of `caps`). The design lets an owner remove a link there. Decide if this matters.
- Show `sent_by` in the label when the form of the value is fixed.
