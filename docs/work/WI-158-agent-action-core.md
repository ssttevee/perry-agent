# WI-158: Agent action core: user, levels, confirmation, record

- Status: done
- Wave: 52
- Depends on: 156
- Path: `crates/perry-server` (a new module for agent actions, migration `0158_agent_actions.sql`, the dialog answer route), `crates/perry-protocol` (the runner request), `crates/perry-runner` (the loopback route)
- Branch: `ssttevee/agent-action-core`

## Goal

Implement sections 3, 4.1, 4.2 and 5 of `docs/design-v10.md`: the shared core that the three tools (WI-159 to WI-161) use. No tool is part of this item.

## Scope

1. Protocol: one runner request for an agent action (`RunnerRequest::AgentAction {session_id, tool, action, args}` or similar) and its answer, additive. The runner loopback route adds the session id.
2. Server: the user of section 3, the level table of section 4.1 as one table in code (a test checks each row), the refusal for `no` and for a missing right.
3. The confirmation of section 5: a server-made `ui_request` (`confirm`) that only the user of section 3 can answer, the answer through `POST /sessions/{s}/ui-response` handled by the server, a wait of at most 10 minutes, and `waiting_ui`.
4. The record table and the rows for done, refused and denied actions.
5. A dispatch point where WI-159 to WI-161 add their actions, with one test action that changes nothing, for the tests.
6. Tests: the user (private and shared), each level, confirm with allow, deny and timeout, the answer from a wrong user, the record, a call that goes around the extension.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

Done:

- Protocol: `RunnerRequest::AgentAction {session_id, tool, action, args}` and `RunnerResponse::AgentActionResult {result}` (additive, wire test). Runner: `POST /agent-actions` with `{tool, action, args?}`. The body cannot name the session or a confirmation. The route waits 11 minutes.
- Server, `api/agent_actions/`: the gate (`mod.rs`), the level table (`levels.rs`, all rows of section 4.1 in blocks for the three tools, test of each row), the confirmation (`confirm.rs`), stub modules `session.rs`, `config.rs`, `schedule.rs` (answer `unsupported`), and the test tool `perry_test` (test build only).
- The route `POST /sessions/{s}/ui-response` gives the answer to a server confirmation first. Only the user of the call can answer. The hub marks server requests, so a runner status event does not end them. Status `waiting_ui` counts dialogs of pi and of the server.
- Migration `0158_agent_actions.sql`, `db/agent_actions.rs`, the lists of migration numbers in `db/tests.rs` have 158.
- Design: `docs/design-v10.md` sections 7.1 (how a tool item adds an action) and 7.2 (decisions and review).
- Tests: 41 in `agent_actions` (user, levels, allow, deny, timeout, wrong user, double answer, cancel, status, record, call that goes around the extension), a hub test, a runner loopback test.

Not done: no tool action, no page for the record, no extension code.

Decisions: see `docs/design-v10.md` section 7.2. Main points: a child session uses the user of its root. Reads of workspace config areas need `ManageWorkspaceConfig`. Instance reads are `free` in a private session of an admin and `no` in a shared one. `result` also has `started`, `failed`, `timeout` and `cancelled`.

Codex: plan (gpt-6.1-terra, high) agreed with this design. Review (same model) found five points. Fixed: a level that became stricter before a free action runs (conflict), and a cancel after an allow. Open (in section 7.2): a queued prompt of another user changes the user of a running shared turn; the status restore has a small race; the core cannot check the target of a plan (each tool must).

Checks: `scripts/check-all.sh` on macOS passed (all steps ok). Linux and Windows not run, as the task said.

### Orchestrator

- Accepted as done. The two open points (the user of a queued prompt in a shared session, and the `restore_status` race) are known limits in `docs/design-v10.md` section 7.2 and stay as follow-ups.
- `main` at `d4c852b7`: `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- Runner: say which prompt a running turn works for, so the user of a shared session does not change with a queued prompt (section 7.2).
- The extension (WI-159 to WI-161) must let the call wait 11 minutes and must tell the model that a confirmation can take minutes.
- Each tool item must check the target of its plan again in `execute`.
- A settings page for `agent_actions`.
- Use a conditional update in `restore_status`.
