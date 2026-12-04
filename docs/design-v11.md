# Perry design, iteration 11: workspace data, SSH keys and dotfiles

Status: plan (2026-12-04). This file adds to `docs/design.md` and `docs/design-v2.md` to `docs/design-v10.md`.

## 1. Goal

Agents in the workspace containers reported three problems:

- The container has no space: all Docker data of the host is in one disk image, and the workspace volumes are in it too.
- The container has no build tools (Rust).
- The container cannot push to GitHub: no credentials.

The tools come from the existing per-workspace image (`perry-workspace-dev`, design v8). The other two problems need new parts.

### Decisions of the user (2026-12-04)

| Question | Decision |
|---|---|
| More space for workspaces | A setting puts the data of each workspace (`/ws`) on a host folder, not in a Docker volume. |
| Dev image | Perry Dev and Fabrum both use `perry-workspace-dev`. |
| Credentials | SSH key management: generate and import, with or without a passphrase. Passkeys (FIDO keys) can come later. |
| Who owns a key | Instance, workspace and user. |
| Passphrase | Perry never stores it. The app asks the acting user when a key is needed. The unlocked key stays in an ssh-agent for a set time. |
| Dotfiles | Files in `$HOME` of the container (for example `.gitconfig`, `.ssh/config`, `.npmrc`), at the instance and workspace levels. |
| Agent tools | `perry_config` manages keys and dotfiles at the same levels. A private key is never read back. Import of a private key only in the app. |

## 2. Workspace data on a host folder (WI-163)

- New setting `[docker] workspace_data_dir` (env `PERRY_DOCKER_WORKSPACE_DATA_DIR`): a path on the Docker host. The default is empty: Docker volumes, as today.
- When it is set, a new workspace container mounts `<dir>/<workspace id>` at `/ws` (a bind mount). The server makes the folder through the Docker API (a short helper container with the workspace image), because the server container cannot see the host path.
- An existing workspace moves at its next re-creation (an image change, `recreate`, or an update): the helper copies the volume to the folder, checks the copy, and then the new container uses the folder. The old volume stays, so a rollback to an old server finds the old data (without the changes since the move). An admin removes old volumes later (a follow-up).
- The inner Docker data (`/var/lib/docker` of the workspace, the `-docker` volume) stays a Docker volume, because overlay storage does not work on every host file system (for example a FUSE share).
- The folder must be on a local file system that keeps owners and modes, not a FUSE or union mount and not a network share. Reasons: speed with many small files, hard links (git, cargo), file watches and file locks. Other tools must not move the files while workspaces run. The docs say this. The server checks at start that it can make a folder and set its mode, and logs an error if not.
- The settings show the data place of each workspace (volume or folder).

### 2.1 Decisions of WI-163

The code is in `crates/perry-server/src/docker/` (`data_dir.rs` has the helper scripts). A Codex plan and a Codex review checked the design for data loss. The review found five points. All are fixed: the order of the marker, the helper that outlives the server, an empty wait result, the check of hard links, and the dependency of the old path on the image shell.

- **Where the move happens.** In `create()` of the runtime, when a new container is made. The old container is already removed, so nothing writes to the old volume. A container that stays (same image) is never changed. A move needs no database change, so the rollback rule of `AGENTS.md` holds.
- **State in marker files, not in the database.** The helper keeps the state next to the data, so a crash or a restart cannot lose it:
  - `<dir>/.perry-<id>.complete`: the folder `<dir>/<id>` is complete. A folder without this file is never used as the place of the data.
  - `<dir>/.perry-<id>.staging` and `.perry-<id>.verified`: a copy in progress, and a copy that passed the check. The helper deletes an old staging folder and copies again. It never merges.
  - `.perry-moved` in the old volume: the data moved to the folder that the file names.
- **Copy, check, switch.** `cp -a` into the staging folder. Then the check compares the lists of entries (path, type, mode, owner, size, link count, link target) and the SHA-256 of each file. Extended attributes and ACLs are copied by `cp -a`, but not checked. Then the helper writes `.perry-moved` in the old volume (it takes it back if a later step fails), renames the staging folder and writes the `complete` file. A crash after the rename is finished by the next run (the `verified` file shows that the copy passed). A run that finds the `complete` file and no `.perry-moved` writes it again. A `.perry-moved` that names the same folder, with no `complete` file, does not block a new copy: the volume is still the place of the data.
- **Failure rules.** Exit code 20 (copy or check failed, nothing committed): the workspace keeps its volume and the server logs the error. All other results (a foreign folder, a move to another place, a helper that cannot run or ends in an unknown way) stop the start with the state `error`. The reason: the volume can be out of date, so the server does not use it.
- **Setting removed or changed.** The old volume has `.perry-moved`, so the server refuses to use it and says so (a check with a read-only helper at each container creation of a workspace that has an old volume). If this check cannot run (for example an image with no shell), the server logs a warning and uses the volume, so the old path does not break. Set the same folder again. There is no automatic move back.
- **Removal.** Removing a workspace removes the volumes as before. It never deletes the host folder. The server logs the path.
- **The helper.** It has one name for each workspace (`perry-helper-<id>`). Docker refuses a second helper of the same workspace, also after a server crash that left a helper running. The server does not start a helper while one runs. It uses the workspace image, replaces the entrypoint with `/bin/sh -c <script>`, has no network and no privileges, and Docker removes it. The path and the workspace ID are checked first: an absolute path with no `..`, `:` or `,`, and an ID of letters, digits and `-`.
- **Start check.** At server start, a helper makes a folder in `<dir>`, sets mode 750 and owner 12345:12345, and reads them back. A failure is logged as an error. The start continues. This check does not prove that all metadata (xattrs, hard links) works.
- **Settings answer.** The workspace has the optional field `data_place` (`volume` or `folder`). The server sets it from the mount of the container that it started. It is empty until the server starts the container once. It names the real mount, not the setting.
- **Rollback.** An old server finds the old volume with the data of the time of the move. It does not know the folder. Later changes are only in the folder. The docs say this.
- **Not done (follow-ups).** A command to remove old volumes and folders. A move from a folder back to a volume. A move from one folder to another. Support for a Docker host path with a colon (for example a Windows path). A check that finds a moved workspace whose old volume an admin removed before the setting changed.

## 3. SSH keys (WI-164, WI-165)

### 3.1 Data

- A key is a secret (the existing `secrets` table, scopes `global`, `workspace`, `user`) with the reserved name `ssh.<name>`. The value is the private key in OpenSSH format, encrypted as all secrets. A second row of metadata (or a new table `ssh_keys`, decided by WI-164) has the name, the type, the public key, the fingerprint, `has_passphrase`, and the times.
- Generate: the server makes an `ed25519` key, with an optional passphrase that the user gives in the app at that time. The answer has the public key, so the user can paste it into GitHub. The passphrase is not stored.
- Import: the user pastes a private key in the app. A key with a passphrase stays encrypted. The server reads the public part (it can do this without the passphrase for OpenSSH keys) and checks the format. A key in another format is refused with a clear text.
- The public key and the fingerprint are readable for all who can see the level. The private key is never sent back by any route.

### 3.2 Which keys a session gets

- All sessions of a workspace: the instance keys and the workspace keys. A workspace key with the same name replaces an instance key.
- A private session (`docs/design-v10.md` section 2) also gets the user keys of its owner. A shared session never gets a user key.
- The runner starts an ssh-agent for the workspace (instance and workspace keys) and a separate agent for each private session that has user keys. Each pi process, terminal and session command gets `SSH_AUTH_SOCK` of its agent. A key without a passphrase is added to the agent when the runner gets it. A key with a passphrase is added only after an unlock (3.3).
- `~/.ssh/known_hosts` has the host keys of github.com, gitlab.com and codeberg.org by default (from a file in the image). A dotfile (section 4) can add more. `StrictHostKeyChecking` stays on.

### 3.3 Passphrase dialog

- When ssh needs a key that is locked, the runner asks the server (through a helper that ssh starts as `SSH_ASKPASS`, with `SSH_ASKPASS_REQUIRE=force`, or through the agent confirm path; WI-164 decides). The server shows a password dialog to the acting user (`docs/design-v10.md` section 3) through the same server-made `ui_request` as the confirmation of agent actions (WI-158), with a `password` flag so that the client hides the input. An old client shows a plain input; the dialog text says so.
- Only the acting user can answer. A wrong passphrase gives a second try, then an error. No answer in 5 minutes: the ssh command fails.
- The unlocked key stays in the agent for the time of the setting `unlock_ttl` (default 1 hour, `ssh-add -t`). The passphrase is never written to disk, the database or a log.

### 3.4 Clients (WI-165)

- Settings > Instance > SSH keys (admins), Settings > workspace > SSH keys (owners), and Settings > Account > SSH keys (each user).
- Each page: the list (name, type, fingerprint, passphrase yes or no, public key with a copy button), "Generate", "Import", "Delete".
- The password dialog: a hidden input for a `ui_request` with the `password` flag.

## 4. Dotfiles (WI-166, WI-167)

- A dotfile is a file with a path under `$HOME` (for example `.gitconfig`, `.ssh/config`, `.config/gh/config.yml`), at the instance or workspace level. A workspace file with the same path replaces the instance file. A workspace can hide an instance file with an empty "unset" entry.
- Storage: the config file storage of the layers with a new kind or prefix (WI-166 decides), with revisions and `If-Match`, as the layer files.
- The runner writes the merged files into `$HOME` at each start and after each change, with mode 0600 for files under `.ssh/` and 0644 for the others. A file that Perry wrote and that has no entry now is removed. Perry does not touch files that it did not write.
- Paths: relative, no `..`, at most 256 KiB for a file, at most 100 files. Perry refuses paths that it owns: `.ssh/known_hosts` is merged (the Perry default plus the dotfile), and the git credential files and `GH_CONFIG_DIR` of `docs/design.md` stay as they are.
- Git author: the runner sets `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL`, `GIT_COMMITTER_NAME` and `GIT_COMMITTER_EMAIL` for each pi process from the profile of the acting user (display name and email), unless the environment settings of `docs/design-v9.md` section 11 set them. A dotfile `.gitconfig` can set a default for commits without a user.
- Clients (WI-167): Settings > Instance > Dotfiles and Settings > workspace > Dotfiles, with the same editor as the config files, and the effective list with the source of each file.

## 5. Agent tools (WI-168)

New areas of `perry_config` (`docs/design-v10.md` section 6), with the levels of section 4.1 of design v10 (as `secrets`):

- `ssh_keys`: `list` (name, type, fingerprint, public key, `has_passphrase`), `generate` (`name`, `level`; no passphrase from a tool, because a passphrase in a transcript adds nothing; the answer has the public key), `delete`. No `import`: a private key never goes through a transcript. The `user` level works only in a private session of that user.
- `dotfiles`: `list`, `read`, `write`, `delete`, like `files`, with the diff in the dialog.

## 6. Work items

| Item | Content | Depends on |
|---|---|---|
| WI-163 | Workspace data on a host folder | – |
| WI-164 | SSH keys: server, runner, agents, passphrase dialog | 158 |
| WI-165 | SSH keys: clients and the password dialog | the API of 164 |
| WI-166 | Dotfiles: server, runner, git author | – |
| WI-167 | Dotfiles: clients | the API of 166 |
| WI-168 | `perry_config` areas `ssh_keys` and `dotfiles` | 164, 166 |
