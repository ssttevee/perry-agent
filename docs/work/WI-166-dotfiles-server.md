# WI-166: Dotfiles: server, runner and git author

- Status: done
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

What I did:

- Protocol: `perry_protocol::dotfiles` has the REST types, the path and content rules (shared by the server and the runner) and the new runner message `sync_dotfiles`.
- Server: migration `0166_dotfiles.sql` (table `dotfiles`), `db/dotfiles.rs`, `layers/dotfiles.rs` (merge, effective set), `api/dotfiles.rs` (routes), the push in `push_workspace`, the right `Action::ManageDotfiles`, and `api/git_author.rs` (git author in the `env` of `start_session` and `fork_session`).
- Runner: `daemon/dotfiles.rs` (manifest, plan, write, removal, `known_hosts` merge) and `daemon/dotfiles_fs.rs` (file operations with directory handles and `O_NOFOLLOW` on Unix). New config fields `home_dir` and `known_hosts_default`.
- Docs: `docs/design-v11.md` section 4.1 has the routes, the rules and the decisions. `docs/design.md` has the routes and the message.
- Tests: protocol rules, db (revisions, limits, races, conflicts), merge, API (`tests/dotfiles_api.rs`: rights, conditions, rules, limits, conflicts, push), git author (`tests/git_author.rs`: shared, private, settings override, no profile), runner (modes, removal, manifest, symlinks, crash states, `known_hosts`, wire). The two migration tests have the new number 166.
- Check: `scripts/check-all.sh` passes on macOS (all steps `ok`). I ran no checks on Linux or Windows, as the task said. The runner code has `#[cfg(unix)]` and a path-based fallback for Windows that no Windows run has tested yet.

Decisions:

- Own table, not a prefix in `config_files`: the layer builder would copy those files into the agent dir.
- Route shapes were not in section 4. They are now in section 4.1 (WI-167 uses them).
- Rights: owners and admins, also for reads (a dotfile can hold a token). This is stricter than the config files.
- A separate message `sync_dotfiles` after `sync_config`, not a new field: no change to the `sync_config` interface and no conflict with WI-164. An older runner answers `unsupported` and the push counts as done.
- The git author is set by the server in `start_session.env`. The runner needs no change, and the settings win because the server leaves out a name that the settings have.
- A manifest on the volume lists the files that Perry wrote, with hashes. A file that Perry did not write is never replaced (unless the content is the same) and never removed.
- The default `known_hosts` is read from `PERRY_KNOWN_HOSTS_DEFAULT` (default `/opt/perry/ssh/known_hosts`) when the file exists. I did not add the file.

Codex:

- Plan (`gpt-6.1-terra`, high): used for the data model, the manifest and the test list. I did not follow two points: a field in `sync_config` (I used a separate message) and the author through new `StartSession` fields (I used the existing `env`). It proposed config-file rights; I chose owner-only.
- Review (`gpt-6.1-terra`, high): 5 findings, all fixed. (1) Race on parent folders: fixed with `openat` and `O_NOFOLLOW` on Unix. (2) A `pending` entry could claim an unrelated file: now it counts only when the file has that content. (3) A predictable temporary name could delete a user file: unique names, never removed by name. (4) Deleting an unset entry could make the set invalid: now checked. (5) An existing `.ssh` kept a wide mode: now 0700. No finding for the git author, the route rights, the wire or the migration. The check after the fixes also showed that the db check treated an unset entry as a file; this is fixed too.

Not done:

- No check on Linux and Windows (the task asked for macOS only).
- The Windows path of `dotfiles_fs.rs` does not close the race and sets no file mode.

### Orchestrator checks after the merge

- `main` at `1803748d` (WI-164 and WI-166 merged; seven conflicts where both items added code at the same places, resolved by keeping both): `scripts/check-all.sh` on Windows (10 steps) ok. Linux (11 steps) ok on the second run; the first run lost the link of `perry-desktop` to the out-of-memory killer (6 GB machine). macOS ok on the branch.
- `known_hosts`: WI-164 puts the default in `/etc/ssh/ssh_known_hosts`, which ssh reads next to `~/.ssh/known_hosts`. So a dotfile adds to the default, and the merge of WI-166 finds no default file and writes the dotfile only. This is the wanted result.

## Follow-ups

- WI-164 must put the default `known_hosts` at `/opt/perry/ssh/known_hosts`, or set `PERRY_KNOWN_HOSTS_DEFAULT`. WI-164 also must not write `.ssh/known_hosts` itself when a dotfile entry exists, or the two writers conflict.
- WI-167: the clients. The routes are in `docs/design-v11.md` section 4.1.
- A client event for dotfile changes (as `EnvSettingsChanged`).
- Remove the empty folders that Perry made.
- A shared session keeps the author of its pi process until the process starts again. A terminal and a runner command have no author variables.
- A manifest key with a different case than the new entry stays in the manifest.
- An instance write that makes the set of a workspace too large is refused only for workspaces that have their own files; the push of other workspaces checks the set and fails with `pending`.
