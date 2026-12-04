# WI-168: perry_config: SSH keys and dotfiles

- Status: in-progress
- Wave: 57
- Depends on: 164, 166
- Path: `crates/perry-server/src/api/agent_actions/config.rs`, the `CONFIG` block of `levels.rs`, `docker/runner/pi/perry/config-tool.ts`
- Branch: `ssttevee/config-tool-keys-dotfiles`

## Goal

Implement section 5 of `docs/design-v11.md`: the `perry_config` areas `ssh_keys` and `dotfiles`.

## Scope

1. The areas and actions of section 5, with the levels of the `secrets` rows.
2. The user level of `ssh_keys` only in a private session of that user.
3. No import and no passphrase through the tool. The private key never in an answer, a dialog, the record or a log.
4. Tests and the node test.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

## Follow-ups
