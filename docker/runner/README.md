# Workspace image

This image is the workspace container of one Perry workspace. The published name is `ghcr.io/ssttevee/perry-workspace`. The directory and the binary keep the name `runner`. Design section 8 describes it.
It holds Node 22, pi, git, build tools, Docker Engine (`dockerd`, CLI, buildx, compose plugin) and `perry-runner`.

## Build

Run the build from the repository root. The build context is the whole Cargo workspace.

```sh
docker build -f docker/runner/Dockerfile -t perry-workspace:dev .
```

Build args:

| Arg | Default | Use |
|---|---|---|
| `RUST_VERSION` | `1.100.0` | Rust image tag for the build stage. |
| `NODE_VERSION` | `22.23.5` | Node image tag. pi needs Node 22.19 or newer. |
| `PI_VERSION` | `1.7.0` | Version of `@earendil-works/pi-coding-agent`. |
| `GH_VERSION` | `2.106.1` | Version of the apt package `gh`. The apt repository keeps only the newest version, so an old value stops the build. |
| `GH_KEYRING_SHA256` | (SHA-256) | Checksum of the GitHub apt signing key. Change it when GitHub rotates the key. |
| `CACHE_SUFFIX` | `main` | Suffix of the BuildKit cache id of the `target` directory (`perry-runner-target-<suffix>`). |

The build stage sets `RUSTUP_TOOLCHAIN`, so rustup does not read `rust-toolchain.toml` and does not download the `wasm32` target. BuildKit cache mounts keep the Cargo registry and the `target` directory between builds. The Cargo registry cache (`perry-cargo-registry`, `perry-cargo-git`) is shared. The `target` cache has the id `perry-runner-target-<CACHE_SUFFIX>`. A `target` cache of another branch can hold stale build output, so use one suffix for each branch: `docker build --build-arg CACHE_SUFFIX=my-branch ...`. `scripts/check-all.sh --docker` does this with the branch name (or `PERRY_CACHE_SUFFIX`; `detached` for a detached HEAD). The server image (`docker/server/Dockerfile`) has the same arg, for `perry-server-target-<suffix>`, `perry-ui-target-<suffix>` and `perry-ui-tools-<suffix>`. Remove old caches with `docker builder prune`.

## Run

The container needs `--privileged` for the inner `dockerd`. It needs two volumes.

```sh
docker run -d --privileged --name perry-ws-dev \
  -e PERRY_RUNNER_TOKEN=change-me \
  -v perry-ws-dev-data:/ws \
  -v perry-ws-dev-docker:/var/lib/docker \
  perry-workspace:dev
docker exec perry-ws-dev docker run --rm hello-world
docker exec perry-ws-dev pi --version
docker exec perry-ws-dev perry-runner hello-probe
```

Runner environment variables:

| Variable | Default | Meaning |
|---|---|---|
| `PERRY_RUNNER_TOKEN` | required | Token that the server sends in `hello`. Without it the runner exits, and so does the container. |
| `PERRY_RUNNER_LISTEN` | `0.0.0.0:7070` | Listen address. |
| `PERRY_WORKSPACE_ID` | none | Workspace ID, for logs. |
| `PERRY_WS_ROOT` | `/ws` | Workspace root. |
| `PERRY_PI_BIN` | `pi` | Pi executable. |
| `PERRY_IDLE_TIMEOUT_SECS` | `1800` | Stop a pi process that is idle for this long. |
| `PERRY_HARD_IDLE_TIMEOUT_SECS` | `7200` | Stop a pi process that sent no event for this long. `0` turns it off. |
| `PERRY_BUFFER_CAPACITY` | `10000` | Events kept for each session. |
| `PERRY_DELEGATE_EXTENSION` | `/opt/perry/pi/perry/index.ts` | The pi extension with the `delegate` tool. An empty value turns it off. |
| `RUST_LOG` | `info` | Log filter. |

`perry-runner hello-probe` connects to the daemon on `PERRY_PROBE_URL` (default `ws://127.0.0.1:7070`) with `PERRY_RUNNER_TOKEN`. It does the handshake and a ping, and exits with 0 on success.

- Terminals (design-v2 section 8.3): the runner starts `$SHELL -l` (or `/bin/bash -l`) on a PTY in the `cwd` of a session. The image has bash. A terminal needs no extra package or port: it uses the runner WebSocket. Terminals do not live through a runner restart.
- `/ws` holds repositories, worktrees, sessions and the agent dir.
- `/var/lib/docker` holds the inner Docker state. Use a volume. Do not use an overlay path of the container.
- `PI_CODING_AGENT_DIR` is `/ws/.agent`.
- Port 7070 is for the runner protocol (WebSocket, `GET /healthz` for a plain HTTP check).

Arguments after the image name go to `dockerd`.

## GitHub access (`gh` and git)

The image has the GitHub CLI `gh` (the version is the build arg `GH_VERSION`, from the official GitHub apt repository). Agents use it for pull requests, issues and CI logs. There are two ways to give the workspace access to GitHub. You can use both.

1. Sign in one time. Open a Perry terminal in the workspace and run `gh auth login`.
   - `GH_CONFIG_DIR` is `/ws/.config/gh`. This is on the volume `/ws`. The sign-in stays after a recreate of the container and after a self-update. `HOME` (`/root`) is not on the volume, so do not keep the sign-in there.
   - The container has no keyring, so `gh` writes the token as plain text to `/ws/.config/gh/hosts.yml`.
   - Do not run `gh auth setup-git`. The system git config of the image already makes git use `gh auth git-credential` for `https://github.com` and `https://gist.github.com`.
2. Set a `git.github.com` secret (a token) in the workspace settings. Git uses it for `git push` and `git fetch`. It does not sign in the `gh` command. For the `gh` command, sign in with `gh auth login`.

Order of the git credential helpers: git asks the system helper (`gh`) first. The Perry helper (`credential.helper` with `store --file=/ws/.config/git-credentials`, set through `GIT_CONFIG_*` variables) comes last. When `gh` is signed in, its token wins for github.com. When `gh` is not signed in, it returns nothing, and the `git.github.com` secret is used. Other hosts use only the Perry helper. Do not add an empty `helper =` line to the image config: it would remove the Perry helper.

## Delegates

The image holds the Perry pi extension at `/opt/perry/pi/perry/` (`index.ts`, `delegate.ts`, `side-chat.ts`, `links.ts` and `threads.ts`; TypeScript, loaded by pi without a build step). The runner starts each pi process with `--extension /opt/perry/pi/perry/index.ts`.

- The runner listens on a loopback port (random, `127.0.0.1` only) for the extension. It makes a token for each pi process and gives it to pi in `PERRY_DELEGATE_TOKEN`, with `PERRY_SESSION_ID`, `PERRY_DELEGATE_URL` and `PERRY_DELEGATE_DEPTH`.
- The extension registers the tool `delegate` only when `PERRY_DELEGATE_DEPTH` is `0`. A delegate session has depth `1`.
- A side chat also gets `PERRY_SESSION_KIND=side_chat` and `PERRY_PARENT_SESSION_ID`. Then the extension adds a `before_agent_start` hook (the context of the main session as the custom message `perry-side-chat-context`) and the alias tool `read_main_session`. Both use the loopback routes `/side-chat/context` and `/side-chat/parent/entries`.
- All sessions get the part `links.ts`: a `before_agent_start` hook that asks `GET /context/links` and returns the links of the prompt as the custom message `perry-thread-links` (`details.delivery_id`, `details.links`). It sends one message for each delivery id and forgets the id at `agent_settled`.
- All sessions get the part `threads.ts`: the tool `read_thread`. List mode calls `GET /threads`, read mode calls `GET /threads/{id|parent}/entries`. The runner asks the server for the readable set at each call and refuses a thread outside it.
- To test the extension without pi: `node --test docker/runner/pi/perry/*.test.mjs` (Node 22.18 or newer).

## Entrypoint

`tini` is PID 1. It runs `entrypoint.sh`, which does these steps:

1. Move all processes to a child cgroup (cgroup v2), and enable the controllers.
2. Remove stale pid and socket files of `dockerd` and `containerd` (a killed container leaves them). The state in `/var/lib/docker` stays.
3. Start `dockerd` in the background. Wait until `docker info` works. The timeout is `PERRY_DOCKERD_TIMEOUT` seconds (default 60).
4. Run `perry-runner`. When `PERRY_RUNNER_STUB=1`, run `sleep infinity` instead (debug only).
5. On SIGTERM or SIGINT, stop the runner and then `dockerd`, and exit 0. If a child exits, stop the other one and exit with an error.

The image does not set `PERRY_RUNNER_STUB`. The runner daemon runs by default.

## SSH keys (WI-164)

- The image has `openssh-client`. `/etc/ssh/ssh_known_hosts` (from `docker/runner/ssh/ssh_known_hosts`) has the host keys of github.com, gitlab.com and codeberg.org. The build checks the fingerprints. To change a key, change the file and the list in the Dockerfile.
- `/etc/ssh/ssh_config.d/50-perry.conf` names the key files `${PERRY_SSH_DIR}/slot0` to `slot15`. The runner writes there the keys that have a passphrase, and gives each process that has an agent its own `PERRY_SSH_DIR`, `SSH_AUTH_SOCK` and `SSH_ASKPASS`. The image sets a default `PERRY_SSH_DIR`, because ssh stops when the variable is not set.
- The runner keeps the agents and their key files in `PERRY_SSH_ROOT` (default `/tmp/perry-ssh`, mode 0700). Do not put it on a volume. At start the runner takes an exclusive lock on the file `lock` in this directory, stops the agents of an earlier run and removes their directories. If another live process holds the lock, the runner does not touch the directory and runs with the SSH agents off (it writes a warning). Each runner on one machine needs its own directory.
- Keys without a passphrase never go to a file: they go into the agent through `ssh-add -`.
- A shell on a terminal asks for a passphrase on the terminal itself. A process without a terminal (pi, and a command that it runs) asks the app through the helper `perry-runner ssh-askpass`.

## Smoke test

```sh
docker/runner/smoke-test.sh
```

The script builds the image (skip with `PERRY_SKIP_BUILD=1`), starts it with two new volumes, and runs `docker run hello-world` and `pi --version` inside it. It also checks that the `perry-runner` daemon answers `GET /healthz` and a WebSocket `hello` (`perry-runner hello-probe`), and that a wrong token fails. It then kills and starts the container to test stale file cleanup, and repeats the checks. It stops the container, checks the exit code, and removes the container and volumes. It needs network access.

## Multi-arch (arm64 and amd64)

- All base images and the Docker apt repository support both architectures. The Dockerfile uses `dpkg --print-architecture`, so it has no arch-specific lines.
- Build for the native arch for local tests. Build both with buildx:

  ```sh
  docker buildx build --platform linux/amd64,linux/arm64 \
    -f docker/runner/Dockerfile -t <registry>/perry-workspace:dev --push .
  ```

- Cross builds of the Rust stage use QEMU and are slow. Prefer native builders for release images.
- Tested: arm64 on Docker Desktop (macOS). amd64 was not tested.

## Notes and limits

- The container runs as root. `dockerd` needs it. Sysbox can replace `--privileged` later (design 8.5).
- `iptables` uses the Debian nft variant. Docker Desktop works with it. An old host kernel can need `iptables-legacy`.
- Docker apt packages are not version-pinned. The log of WI-007 records the tested versions.
