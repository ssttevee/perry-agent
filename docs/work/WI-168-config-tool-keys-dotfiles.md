# WI-168: perry_config: SSH keys and dotfiles

- Status: done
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

- Done: the areas `ssh_keys` (`list`, `generate`, `delete`; scopes `workspace`, `instance`, `user`) and `dotfiles` (`list`, `read`, `write`, `delete`; scopes `workspace`, `instance`) of `perry_config`. They call the handlers of the REST routes of WI-164 and WI-166. Design notes are in `docs/design-v10.md` section 7.4.
- Not done: no `import`, no passphrase, no `unset` entry for dotfiles (by design or follow-up).
- Decisions: the scope `user` is for `ssh_keys` only. The rows are `no` in a shared session and free in a private one, with a second check of the private flag in the tool. The user rows have the right `View`. The workspace key rows have `ManageSecrets`, also for `list`. Dotfile reads have `ManageDotfiles`. The instance rows follow the other instance rows. A dotfile is hidden (no diff, no read) by path, by a private key block and by credential words. The user part of a URL is masked in other files.
- Codex plan (gpt-6.1-terra, high): used. It proposed the `user` scope key and the metadata-only lists.
- Codex review (same model, focus on leaks): no leak of a private key or a passphrase. Two findings, both fixed: secret folders matched only at the start of a path; credentials in ordinary files (for example an `Authorization` header in `.gitconfig`) passed the URL filter.
- Checks: `scripts/check-all.sh` on macOS passed (all steps ok). Not run on Linux and Windows: the task said to run macOS only.

### Orchestrator

- Decision: the `user` key changes stay free in a private session of that user. This follows the rule of design v10: a private session has the rights of its owner, and only instance changes ask. A user key is less than an instance key.

### Orchestrator checks after the merge

- `main` at `e124c5d3` (WI-165, WI-167 and WI-168): `scripts/check-all.sh` on Linux (11 steps, with `CARGO_BUILD_JOBS=2` for the memory of the machine) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- A conditional delete by revision for dotfiles and SSH keys in the database layer (the check and the delete are two steps).
- An `unset` entry for dotfiles through the tool.
- The hiding of dotfile content is a safe guess by path and words. A read in a shared session puts shown text in the transcript for all members.
- Ask the user whether the `user` key changes (`generate`, `delete`) should need a confirmation in a private session. They are free now, as the workspace rows.
