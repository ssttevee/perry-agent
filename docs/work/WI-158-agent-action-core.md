# WI-158: Agent action core: user, levels, confirmation, record

- Status: in-progress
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

## Follow-ups
