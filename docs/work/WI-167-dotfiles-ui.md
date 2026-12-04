# WI-167: Dotfiles: clients

- Status: in-progress
- Wave: 56
- Depends on: 166 (API contract)
- Path: `crates/perry-client-core`, `ui/perry-ui` (two settings pages), `ui/fixture`
- Branch: `ssttevee/dotfiles-ui`

## Goal

Implement the clients of section 4 of `docs/design-v11.md`: Settings > Instance > Dotfiles and Settings > workspace > Dotfiles.

## Scope

1. Client core: the dotfile routes of WI-166.
2. UI: the list with the source of each file, the editor of the config files, add, change, unset, delete, the conflict on a revision.
3. Fixture and tests.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

## Follow-ups
