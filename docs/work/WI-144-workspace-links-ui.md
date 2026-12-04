# WI-144: Workspace links: settings page and message label

- Status: in-progress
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
