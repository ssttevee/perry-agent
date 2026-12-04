# WI-160: The perry_config tool

- Status: in-progress
- Wave: 53
- Depends on: 158
- Path: `crates/perry-server` (the config actions in the agent action module), `docker/runner/pi/perry/` (a new part of the extension and its node test)
- Branch: `ssttevee/perry-config-tool`

## Goal

Implement the `perry_config` tool of section 6 of `docs/design-v10.md` with the levels of section 4.1. Use the code of the REST routes, not a copy.

## Scope

1. The areas `files`, `pi_settings`, `providers`, `env`, `secrets`, `projects`, `links`, with `scope` `workspace` and `instance`.
2. A secret value is never read back. The confirmation text names the secret, not its value.
3. The confirmation text of a file change has the path and a short diff.
4. The extension part and the tool text, with the note about secrets in the transcript.
5. Tests for each area, the levels, the instance scope for an admin and a non-admin, and the node test.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

## Follow-ups
