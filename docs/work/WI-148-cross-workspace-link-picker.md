# WI-148: Thread links across workspaces: link picker and chips

- Status: in-progress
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
