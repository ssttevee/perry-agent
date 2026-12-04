# WI-157: Private sessions: clients

- Status: review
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

### What was done

- Protocol (`crates/perry-protocol`, additive, all `serde(default)`): `Session.private`, `private` on `CreateSessionRequest` and `CreateChatRequest`, `private: Option<bool>` on `UpdateSessionRequest`, and `private_sessions` on `VersionResponse`. **WI-156 must reuse these fields.** WI-156 must also set `private_sessions: true` in `GET /version`.
- Client core: `Store::make_session_shared`, `Store::supports_private_sessions`. The actor keeps the flag of each version probe and tells the UI when it changes.
- Fixture: a second user (`TOKEN_SECOND`), a guard that gives 404 on each `/sessions/{s}` route of a private session of another user, list and WebSocket filters (also resync and session subscriptions), delegates, side chats and forks that keep the privacy and the owner, `PATCH {private: false}` that follows the children, and `set_no_private_sessions` to play an old server.
- UI: a "Private" chip with a lock in the draft (project sessions and chats), a lock in both sidebar views and in the session header, "Make shared" in the thread menu and in the More menu with a confirm dialog (all members see it, and it cannot be undone). A child has no "Make shared": it follows its parent. New icon `lock.svg` (Lucide, ISC).
- Tests: protocol wire test, fixture tests (`ui/fixture/tests/private.rs`), UI tests (`ui/perry-ui/src/views/private_tests.rs`).

### Decisions

- Old server: the switch is hidden. An old server ignores the field and would make a shared session, so a visible switch would give a false promise of privacy. The server says it has the feature with `private_sessions` in `GET /version`; a missing flag means "not supported".
- If the switch is on and the user then picks a project on an old server, the draft turns the switch off, shows a message and does not send. The next send makes a shared session.
- `crates/perry-server` has two one-line edits (`private: false` in `api/mapping.rs` and `api/sessions.rs`), only because the new fields break the struct literals. WI-156 replaces them with the real values.
- Terminals in the fixture have no privacy check. Only sessions, events, resync and lists have it.

### Not done

- The GUI check of the switch and the icon in the macOS app. The sub-agent has no GUI access. Headless gpui tests cover the switch, both locks and both menus.
- Checks on Linux and Windows (the task said to run macOS only).

### Checks

- `scripts/check-all.sh` on macOS: all steps `ok`, "All checks passed."
- Codex plan (gpt-6.1-terra, high): the plan matched the work. It said to hide the switch on an old server and to add a capability flag, which I did.
- Codex review: 3 important findings, all fixed: a draft could change from private to shared without a word; the fixture did not filter resync and subscriptions; the capability flag did not notify the UI.

### Orchestrator checks after the merge

- `main` at `b81e6256` (WI-156 and WI-157): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- WI-156: set `private_sessions: true` in `GET /version`, map `sessions.private`, read `private` on both create requests and on `PATCH`.
- Do the GUI check of WI-157 in the macOS app.
- Add a privacy check for terminals in the fixture (low value).
