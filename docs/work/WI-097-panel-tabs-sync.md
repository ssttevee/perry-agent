# WI-097: Panel tabs shared by all users of a session

- Status: in-progress
- Wave: 28
- Depends on: 096
- Path: `crates/perry-server`, `crates/perry-protocol` (event), `crates/perry-client-core`, `ui/perry-ui/src/model/panel.rs`, `ui/perry-ui/src/views/panel/`
- Branch: ssttevee/sync-panel-tabs-per-session

## Goal

See `docs/design-v6.md` section 11.3.

## Scope

- Server: a table for the panel tabs of each session (tabs as JSON, a revision), REST to get and put them with the known revision (409 with the current list on a conflict), and a WebSocket event `panel_tabs` to all clients that can see the session. Remove the row when the session is deleted. All users of the session share one list.
- UI: the tab list comes from the server. The local setting `panel.tabs` stays only as a cache for the first draw. The active tab, the width and the open flag stay local.
- A tab that points to a thing that is gone is removed (a closed terminal, a removed file, an archived side chat).

## Acceptance criteria

- Server tests: get, put, conflict, the event to all members that can see the session (and not to others), delete with the session.
- GPUI tests: a `panel_tabs` event changes the tabs; a local change sends a put; a conflict merges again.
- `scripts/check-all.sh` passes.
- Live check: two Chrome tabs (if possible, two users); a new terminal tab in one shows in the other; a close in one closes it in the other.

## Log

## Follow-ups
