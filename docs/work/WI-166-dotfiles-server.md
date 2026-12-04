# WI-166: Dotfiles: server, runner and git author

- Status: in-progress
- Wave: 55
- Depends on: –
- Path: `crates/perry-server` (storage, routes, the push), `crates/perry-protocol`, `crates/perry-runner` (write the files to `$HOME`, the git author variables), `docs/design.md`
- Branch: `ssttevee/dotfiles-server`

## Goal

Implement section 4 of `docs/design-v11.md` without the clients: dotfiles at the instance and workspace levels, written into `$HOME` of the container, and the git author of each session from the acting user.

## Scope

1. Storage and routes with revisions and `If-Match`, the merge and the unset entry, the path rules.
2. The push and the write in the runner (modes, removal of old Perry files, no touch of other files, the merge of `known_hosts` with the default of WI-164 if it is there, else only the dotfile).
3. The git author variables for each pi process from the acting user, unless the environment settings set them.
4. Tests: the merge, unset, the path rules, the write and the removal, the modes, the git author for a shared and a private session.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

## Follow-ups
