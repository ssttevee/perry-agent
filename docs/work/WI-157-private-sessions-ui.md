# WI-157: Private sessions: clients

- Status: in-progress
- Wave: 51
- Depends on: 156 (API contract)
- Path: `crates/perry-client-core`, `ui/perry-ui` (the new session dialog, the new chat action, the sidebar, the session header and menu), `ui/fixture`
- Branch: `ssttevee/private-sessions-ui`

## Goal

Implement section 2.3 of `docs/design-v10.md`: a "Private" switch when a person creates a session or a chat, a lock icon, and "Make shared" in the session menu. The API is in section 2.2 (the field `private` on create, `Session.private`, `PATCH /sessions/{s}` `{private: false}`). WI-156 builds the server in parallel; use the fixture server.

## Scope

1. Client core: `private` on create, `Session.private`, the switch to shared.
2. UI: the switch in the new session dialog and on the new chat action; the lock icon in the sidebar and the header; "Make shared" with a warning text (the session becomes visible to all members, and this cannot be undone).
3. Fixture: the field and the rules for a second user (404).
4. Tests: create private, the icon, make shared, an old server without the field (the switch is hidden or the field is ignored; decide and write why).

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- The GUI check of the switch and the icon in the macOS app.

## Log

## Follow-ups
