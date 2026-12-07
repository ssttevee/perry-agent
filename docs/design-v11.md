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

- A key has two rows. The metadata is in the new table `ssh_keys` (migration `0164_ssh_keys.sql`): `id`, `scope` (`global`, `workspace`, `user`), `owner_id`, `name`, `key_type`, `public_key`, `fingerprint`, `has_passphrase`, `created_at`, `updated_at`. The private key is the secret `ssh.<name>` of the same scope and owner (the table `secrets`, encrypted as all secrets). One transaction writes or removes both rows. A name is unique at its level.
- The secret routes hide the names that start with `ssh.` and refuse writes to them. Only the SSH key routes write them.
- Generate: the server makes an `ed25519` key. The user can give a passphrase in the app. The passphrase encrypts the stored key (OpenSSH format, bcrypt KDF) and is not stored. The answer has the public key, so the user can paste it into GitHub.
- Import: the user pastes a private key in the OpenSSH format. A key with a passphrase stays encrypted. The server reads the public part without the passphrase and checks the format. Keys in an old PEM format, PuTTY keys, public keys and keys on a security key (FIDO) are refused with a clear text. The comment of an imported key is not shown.
- The public key and the fingerprint are readable for all who can see the level. The private key and the passphrase are never in an answer, a log, a record or an event.
- Limits: 32 keys at one level, a private key of at most 32 KiB, a name of 1 to 64 characters (`a-z`, `A-Z`, `0-9`, `.`, `_`, `-`; the first is a letter or a digit).

### 3.1.1 Routes (the contract for WI-165)

All paths start with `/api/v1`. The three levels have the same four routes:

| Level | Base path | Read | Write |
|---|---|---|---|
| Instance | `/config/global/ssh-keys` | any signed-in user | instance admins |
| Workspace | `/workspaces/{ws}/ssh-keys` | `View` | `ManageSecrets` (owners) |
| User | `/users/me/ssh-keys` | the user | the user |

```
GET    <base>                 -> {items: [SshKeyInfo]}            (ordered by name)
POST   <base>/generate        {name, passphrase?}  -> 201 SshKeyInfo
POST   <base>/import          {name, private_key}  -> 201 SshKeyInfo
DELETE <base>/{name}          -> 204
```

`SshKeyInfo` is `{scope, name, key_type, public_key, fingerprint, has_passphrase, created_at, updated_at}` (`perry-protocol` `SshKeyInfo`). `scope` is `global`, `workspace` or `user`. `public_key` is one line (`ssh-ed25519 AAAA...`, no comment). `fingerprint` is `SHA256:...`.

Errors: 400 `invalid_request` (a bad name, a bad key; the message says what is wrong, and never shows the key), 409 `conflict` (the name exists; Perry never replaces a key, so the user deletes it first), 409 `limit`, 403 `forbidden`, 404 (a missing key, a workspace that the user cannot see). A change to the instance or a workspace level returns the header `x-perry-sync: ok|pending`, as for the secrets. A user key change sends the keys to the runners of the private sessions of that user.

### 3.2 Which keys a session gets

- All sessions of a workspace: the instance keys and the workspace keys. A workspace key with the same name replaces an instance key.
- A private session (`docs/design-v10.md` section 2) also gets the user keys of its owner. A shared session never gets a user key. A child of a private session (a delegate, a side chat, a scheduled run of a private schedule) is private and has the same owner, so it gets the same keys.
- The server sends the keys to the runner (`docs/design.md`, runner protocol): `set_ssh_keys {keys, unlock_ttl_secs}` has the workspace set, in full, with each push of the workspace (after a runner connects and after each change). `set_session_ssh_keys {session_id, keys}` has the user keys of one private session. The server sends it before each start of a pi process or a terminal of that session, and after each change of the user keys. An empty list removes the agent of the session. Both are separate messages, so an old runner (`unsupported`) still works, without SSH keys.
- The runner starts one ssh-agent for the workspace (instance and workspace keys) and one for each private session that has user keys (workspace keys and user keys). A pi process and a terminal get `SSH_AUTH_SOCK` of the agent of their session. A session with no agent of its own uses the workspace agent. A key without a passphrase goes into the agent through `ssh-add -` and is never a file.
- A key with a passphrase is a file `slot<N>` (mode 0600) in the private directory of the agent, with the public key in `slot<N>.pub`. The system `ssh_config` of the image has `IdentityFile ${PERRY_SSH_DIR}/slot0` to `slot15`, so ssh finds the files. At most 16 keys with a passphrase for one agent.
- A change of the key list keeps the keys that stay in the list, also the unlocked ones. A key that leaves the list leaves the agent and its file is removed.
- `/etc/ssh/ssh_known_hosts` has the host keys of github.com, gitlab.com and codeberg.org by default (from a file in the image, with the fingerprints checked at build time). `~/.ssh/known_hosts` and a dotfile (section 4) can add more. `StrictHostKeyChecking` stays on.
- Take-back: when a private session becomes shared, the server first takes the user keys from the runner (an empty `set_session_ssh_keys` for the session and its private children) and ends its open unlock dialogs. If the runner cannot do it, the change fails (503 `ssh_keys_in_use`) and the session stays private. This is only needed when the owner has user keys.
- Limit (the same as `docs/design-v10.md` section 2.2): all sessions of a workspace run in one container with one OS user. A shell in a shared session can look for the socket of another agent or for the key files, and use them. Perry makes sure that it never gives a user key to a shared session, and it cannot stop a shell that looks for the files. The docs say this. The agent of a private session is stopped when the session becomes shared.
- Not done: the git operations of the runner itself (for example the clone of a project with an SSH URL) do not use the agent. Only the processes of a session do.

### 3.3 Passphrase dialog

Decision (WI-164): `SSH_ASKPASS` with a helper, and the runner mediates the unlock. Reason: ssh calls the helper only for a key file that it must read. It never calls it for a key that is only in an agent, and `ssh-add -c` asks to confirm a key that is already unlocked. So a locked key is a file, and the helper asks the runner when ssh must read it.

- The runner gives each pi process `SSH_ASKPASS` (a script that starts `perry-runner ssh-askpass`), `SSH_ASKPASS_REQUIRE=force` (a pi process has no terminal), `PERRY_SSH_SOCKET`, `PERRY_SSH_DIR` and `PERRY_SSH_SESSION` (the session id). A terminal gets the same, without `SSH_ASKPASS_REQUIRE`: ssh asks on the terminal itself.
- The helper answers only the prompt `Enter passphrase for <PERRY_SSH_DIR>/slotN`. It refuses all other prompts (a password, a host key question). It sends the prompt and the session to the runner over a socket (mode 0600). It prints the passphrase that the runner gives. A message for the user goes to the standard error. The passphrase is never in an argument, an environment variable, a file or a log.
- The runner asks the server with the runner request `ssh_unlock {session_id, key_id, retry}` and waits. The runner refuses a request for the agent of another private session. Then the runner checks the answer with `ssh-add -t <unlock_ttl> slotN`. For this it gives `ssh-add` a one-use grant (a random token in `PERRY_SSH_GRANT`), so the helper of `ssh-add` gets the passphrase from the runner and not from the user. A wrong passphrase gets one more try (`retry: true`). Then the helper fails with a clear text, and ssh goes on without the key. A second ssh call that waited for the same key gets the passphrase from the memory of the runner for 2 seconds.
- The server shows the dialog to the acting user (`docs/design-v10.md` section 3) through the same server-made `ui_request` as the confirmation of agent actions (WI-158). The request is the pi `input` method with one more field:

  ```json
  {"type": "extension_ui_request", "id": "perry-confirm-<uuid>", "method": "input",
   "title": "Passphrase for SSH key \"deploy\"", "message": "...", "placeholder": "", "password": true}
  ```

  A client that knows `password: true` shows a hidden input (the contract for WI-165). An old client shows a plain input, and the `message` says so. The title says "Wrong passphrase ... Try again" for the second try.
- The answer is `POST /sessions/{s}/ui-response` with `{request_id, value: "<passphrase>"}`, or `{request_id, cancelled: true}`. The server handles it itself. It does not go to the runner as a pi dialog, and it is not stored. `ui_resolved` has no answer. `{confirmed: ...}` for a password dialog, and `{value}` for a confirmation, give 400. Only the acting user can answer: another user gets 403 and the dialog stays open. A second answer gets 409 `ui_not_pending`.
- The server checks the key again after the answer. A change of the user, the session or the key during the dialog ends the unlock (`cancelled`). The rules for a key: an instance key, any session; a workspace key, the sessions of that workspace; a user key, only a private session of its owner, asked by the owner. Any other request gets `not_found`, so a key of another level is not visible.
- No answer in 5 minutes (`PASSWORD_WAIT`): the ssh command fails (`timeout`). A cancel gives `denied`. The end of the session or of the runner connection gives `cancelled`. The session status is `waiting_ui` while the dialog is open.
- The unlocked key stays in the agent for the setting `api.ssh_unlock_ttl_secs` (env `PERRY_API_SSH_UNLOCK_TTL_SECS`, default 3600, `ssh-add -t`). The next use after that needs a new unlock. The passphrase is never written to disk, the database or a log. It stays in the memory of the server only while the request is open, and in the memory of the runner for the time of the unlock.

### 3.4 Clients (WI-165)

- Settings > Instance > SSH keys (admins), Settings > workspace > SSH keys (owners), and Settings > Account > SSH keys (each user).
- Each page: the list (name, type, fingerprint, passphrase yes or no, public key with a copy button), "Generate", "Import", "Delete".
- The password dialog: a hidden input for a `ui_request` with the `password` flag (section 3.3). The answer is `value` or `cancelled`.

## 4. Dotfiles (WI-166, WI-167)

- A dotfile is a file with a path under `$HOME` (for example `.gitconfig`, `.ssh/config`, `.config/gh/config.yml`), at the instance or workspace level. A workspace file with the same path replaces the instance file. A workspace can hide an instance file with an empty "unset" entry.
- Storage: the config file storage of the layers with a new kind or prefix (WI-166 decides), with revisions and `If-Match`, as the layer files.
- The runner writes the merged files into `$HOME` at each start and after each change, with mode 0600 for files under `.ssh/` and 0644 for the others. A file that Perry wrote and that has no entry now is removed. Perry does not touch files that it did not write.
- Paths: relative, no `..`, at most 256 KiB for a file, at most 100 files. Perry refuses paths that it owns: `.ssh/known_hosts` is merged (the Perry default plus the dotfile), and the git credential files and `GH_CONFIG_DIR` of `docs/design.md` stay as they are.
- Git author: the runner sets `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL`, `GIT_COMMITTER_NAME` and `GIT_COMMITTER_EMAIL` for each pi process from the profile of the acting user (display name and email), unless the environment settings of `docs/design-v9.md` section 11 set them. A dotfile `.gitconfig` can set a default for commits without a user.
- Clients (WI-167): Settings > Instance > Dotfiles and Settings > workspace > Dotfiles, with the same editor as the config files, and the effective list with the source of each file.

### 4.1 Decisions of WI-166

The code is in `crates/perry-server` (`db/dotfiles.rs`, `layers/dotfiles.rs`, `api/dotfiles.rs`, `api/git_author.rs`), `crates/perry-protocol/src/dotfiles.rs` and `crates/perry-runner/src/daemon/dotfiles.rs`. The clients (WI-167) use the routes below. A Codex plan and a Codex review checked the work.

**Storage.** Migration `0166_dotfiles.sql` adds the table `dotfiles` (`id`, `workspace_id` NULL for the instance, `path`, `content` NULL for an unset entry, `unset`, `updated_by`, `updated_at`, `revision`). It does not use `config_files`: the layer builder would copy a prefix of that table into the agent dir. The revision comes from the same counter as the config files, so `If-Match` works for one file. The unique indexes ignore ASCII case, because macOS and Windows fold case. An unset entry exists at the workspace level only.

**Routes.** `GET /config/global/dotfiles` (a list of files), `GET|PUT|DELETE /config/global/dotfiles/{path}`, `GET /workspaces/{ws}/dotfiles` and `GET|PUT|DELETE /workspaces/{ws}/dotfiles/{path}`. The path is the path under `$HOME` (it can have `/`).

- A file is `{path, content?, unset?, revision, updated_by?, updated_at}`. An unset entry has `unset: true` and no `content`. An empty file has `content: ""`.
- `PUT` takes `{content}` or `{unset: true}` (workspace level only), never both. `If-Match: <revision>` replaces a known version. `If-None-Match: *` creates only. A failed condition gives 412, as for the config files.
- `GET /workspaces/{ws}/dotfiles` gives `{items, inherited, effective}`. `items` are the entries of the workspace. `inherited` are the instance files `{path, content}`. `effective` are the files that the runner writes: `{path, content, source}` with `source` `instance` or `workspace`. All lists are sorted by path.
- Errors (400): `invalid_path`, `reserved_path`, `invalid_content`, `too_many`, `path_conflict`. The `PUT` and `DELETE` answers have the header `x-perry-sync` (`ok` or `pending`).
- Rights: the instance level is for instance admins. The workspace level is for owners and admins (`Action::ManageDotfiles`), **for reads too**. A dotfile can hold a token (`.npmrc`) and can change what each command does. The routes of the config files let every member read, so this is a choice for more safety.

**Rules (shared code, `perry_protocol::dotfiles`).** A path has at most 256 bytes and 8 parts. A part is not empty, `.` or `..`, and has no `\`, `:` or control character. A part does not end with a dot or a space and is not a Windows device name. The runner checks the same rules again. A file has at most 256 KiB and no NUL character. A level has at most 100 files, and so has the effective set of a workspace. A path must not be a file and the folder of another path. Two paths that differ only in case are one path. Perry owns `.config/git-credentials`, `.config/gh` and `.perry` (with any case); `.ssh/known_hosts` is allowed and merged. A write checks the effective set of the workspace. A write at the instance level checks each workspace that has its own files. The server holds one lock for all dotfile writes.

**Merge.** A workspace file replaces the instance file of the same path (case ignored). A workspace unset entry removes it for that workspace.

**Push.** The new runner message `sync_dotfiles {files}` carries the full effective set. It is a separate message and not a field of `sync_config`: the interface of `sync_config` stays as it is. `push_workspace` sends it after `sync_config`, so a connect and each change deliver it. A set that breaks a rule is not sent, and the push fails with a text (`x-perry-sync: pending`). An older runner answers `unsupported`. The server then counts the push as done.

**Runner.** `DaemonConfig.home_dir` (`HOME`) is the target. Without it, an empty set is accepted and a set with files fails. The rules of the write are in the text of `daemon/dotfiles.rs`:

- A manifest on the volume (`<ws root>/.perry/dotfiles.json`) lists the files that Perry wrote, with the SHA-256 of the content (never the content). Perry writes it before and after the write of the files, so a crash leaves a file that Perry still owns.
- A file that is not in the manifest is never removed. It is also not replaced, unless it has the wanted content (Perry adopts it). Otherwise the push reports the path as an error, and the other files are still written.
- A removed entry removes the file only when the content is still what Perry wrote. A file that someone changed stays. Folders stay.
- A file whose last written content is the wanted content is not written again. A change that an agent makes in a dotfile stays until the entry changes.
- On Unix, each file operation opens the parent folders one part at a time with directory handles and `O_NOFOLLOW` (`daemon/dotfiles_fs.rs`). A link that replaces a folder during the run cannot lead out of `$HOME`. A symbolic link or a file in the way is an error. A target that is a link or a folder is never written. The write uses a temporary file with a unique name (`create_new`) and a rename. Perry never removes a file because of its name. The modes are 0600 under `.ssh/` and 0644 elsewhere. The folder `.ssh` gets 0700, also when it exists. On other systems, the code checks each part before the use, and the race is not closed.
- An entry of the manifest that has only a `pending` hash counts as no entry, unless the file has that content. So a crash cannot make Perry replace a file that another process made.
- `.ssh/known_hosts`: when the set has it and the image has the default file (`PERRY_KNOWN_HOSTS_DEFAULT`, default `/opt/perry/ssh/known_hosts`), the result is the default and then the dotfile. Without the default file, the result is the dotfile. Without the dotfile, Perry writes nothing: the default file belongs to the image (WI-164). **WI-164 must use this path or set the variable.**

**Git author.** The server adds `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL`, `GIT_COMMITTER_NAME` and `GIT_COMMITTER_EMAIL` to the `env` of each `start_session` and `fork_session` (new sessions, restarts, forks, side chats and delegates). It uses the acting user of `docs/design-v10.md` section 3 (the owner of a private session, else the user of the last prompt, else the creator) and the display name and email of the profile. A name that the effective environment settings have is not added, so the settings win for each variable. A missing name or email is left out: Perry does not make one up. The runner needs no change, because the runner already gives the `start_session` environment to the process.

- Limit: the environment of a process cannot change. A shared session that gets a prompt from another user keeps the author of its process until the process starts again.
- Limit: the author applies to pi processes only. A terminal and a command that the runner starts have no author variables; the dotfile `.gitconfig` can give a default.

**Not done (follow-ups).** A client event for dotfile changes (as `EnvSettingsChanged`). A removal of the empty folders that Perry made. The author of a shared session for a prompt from another user without a restart.

## 5. Agent tools (WI-168)

New areas of `perry_config` (`docs/design-v10.md` section 6), with the levels of section 4.1 of design v10 (as `secrets`):

- `ssh_keys`: `list` (name, type, fingerprint, public key, `has_passphrase`), `generate` (`name`, `level`; no passphrase from a tool, because a passphrase in a transcript adds nothing; the answer has the public key), `delete`. No `import`: a private key never goes through a transcript. The `user` level works only in a private session of that user.
- `dotfiles`: `list`, `read`, `write`, `delete`, like `files`, with the diff in the dialog.

## 6. Load images from a workspace into the host Docker (WI-172)

### 6.1 Problem

An agent that develops Perry builds the images in the Docker daemon of its workspace container (`scripts/dev/images.sh`). `perry_update` uses the Docker of the host. Design v8 section 5 moves the images through a local registry. A user does not want to run a registry. This section adds a second path with no registry.

### 6.2 Decisions of WI-172

- **Transport: a Docker exec of the server.** The server finds the running workspace container by its Perry labels and runs `docker image save -- <image ids>` in it (no shell, no TTY). It gives the output stream, chunk by chunk, to the image load of the host Docker (bollard `import_image_stream`). Reasons:
  - The server already has the Docker socket and a bollard connection. There is no new endpoint, no new use of the runner token and no new runner protocol part for the archive.
  - The archive has several GB. A runner link message has 15 MiB at most, and an HTTP route of the runner would need a second channel with a second kind of authentication.
  - A Docker exec has a clear end: the exit code of `docker save`. A broken stream and a failed save are easy to tell apart. A route that streams has sent its headers when the save fails.
  - It works with Docker Desktop on macOS and Windows, because the server talks to the daemon, not to a shell of the host.
- **No memory buffer.** The reader of the exec output sends chunks over a queue of 4 entries. The load reads one chunk at a time, so a slow load slows the save. The archive is never stored on disk.
- **Tags last.** The server saves each image by its ID, in its own archive, so the archive has no names. The load answer of the host has one line `Loaded image ID: ...` for each archive. The server uses this ID, not the ID of the workspace: a workspace with the containerd image store and a host with the classic store give the same image different IDs. After each load ends, the exit code of `docker save` is 0, and the answer has one ID, the server adds the names by the IDs of the host. An answer with no ID or with more than one ID is an error. A load that fails before this changes no name of the host. Docker keeps the layers that it loaded. The tag step has no rollback, because Docker has no atomic multi-tag call. A name that was added before a failure stays and points to a complete image.
- **Cancel.** The load drops the stream when it fails or when the request ends. The reader task then closes the connection of the exec. `docker save` gets a closed pipe and ends. The server does not kill other processes of the container.
- **One load at a time.** A second call gets 409.
- **Executors.** A workspace of an executor has no Docker daemon of the workspace container. Images that `run_on` builds are in the executor Docker and are not copied. This is a limit of this item.
- **Same checks as the update.** The route is for an instance admin. The tool works in the sessions of an instance admin, as `perry_update` does (design v8 section 7). The tool has no confirmation, as `perry_update` has none. It is not a row of the level table of design v10: it changes only images that can be removed, and `perry_update` is the step that changes the server.

### 6.3 Interfaces

- `POST /api/v1/admin/images/load` with `{workspace, images: [name]}`. Answer: `{images: [{name, id}]}`. Codes: 400, 403, 404, 409, 502, 503, 507.
- Runner request `load_images {session_id, images}` and answer `images_loaded {images}` (the loopback route `POST /load-images` of the runner has the same body). The request waits up to 45 minutes. Only names and IDs go through the link. An older server cannot decode the request and does not answer, as for `ssh_unlock`.
- The tool `perry_load_images {images: [name]}` in the Perry pi extension. It calls the route `/load-images` of the runner loopback with `node:http`, because the `fetch` of Node stops after 5 minutes without headers.
- Name rules: `repository[:tag]` with a lowercase repository (parts separated by `/`, the first part can have a port) and a tag of `[A-Za-z0-9_.-]`. No digest. At most 16 names. A name is never given to a shell.
- `perry_update` with the full name `perry-server:<tag>` finds `perry-workspace:<tag>` and `perry-executor:<tag>` in the host Docker, moves a dev override (`perry-workspace-dev:<old>`) to `perry-workspace-dev:<tag>`, and pulls none of them (a test covers this). A value without `:` and `/` is a tag of a registry.

### 6.4 Not done

- A workspace override image that is not in the host Docker only gives a warning in the server log. The rollout then tries it and keeps the old image after 120 seconds. The result message of the update says it.
- Progress of the load in the app.

## 7. Work items

| Item | Content | Depends on |
|---|---|---|
| WI-163 | Workspace data on a host folder | – |
| WI-164 | SSH keys: server, runner, agents, passphrase dialog | 158 |
| WI-165 | SSH keys: clients and the password dialog | the API of 164 |
| WI-166 | Dotfiles: server, runner, git author | – |
| WI-167 | Dotfiles: clients | the API of 166 |
| WI-168 | `perry_config` areas `ssh_keys` and `dotfiles` | 164, 166 |
| WI-172 | Load images from a workspace into the host Docker | – |
