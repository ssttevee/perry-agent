# WI-124: Run the server as one container

- Status: done
- Wave: 38
- Depends on: 123
- Path: `crates/perry-server` (`main.rs`, `config.rs`, the `auth`, `docker` and `web` config types), `docker/server/Dockerfile`, `deploy/README.md`, a new guide `docs/install-manual.md`, `docs/authelia.md`
- Branch: ssttevee/single-container-server

## Goal

An advanced user who already has an OIDC provider (for example Authelia) and a reverse proxy must be able to start Perry with one `docker run` of the server image. No compose file, no config file, no setup script, no `docker network create`.

Today the server needs a TOML config file, a secrets key file that the operator makes, and a Docker network that the operator makes and joins. The compose stack and `deploy/setup.sh` stay the easy path. This item adds the manual path for advanced users.

The target command (names are examples):

```sh
docker run -d --name perry-server --restart unless-stopped \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v perry-data:/data \
  -p 8080:8080 \
  -e PERRY_BASE_URL=https://perry.example.org \
  -e PERRY_AUTH_ISSUER=https://auth.example.org \
  -e PERRY_AUTH_CLIENT_SECRET=<secret> \
  -e PERRY_AUTH_ADMIN_GROUP=perry-admins \
  ghcr.io/ssttevee/perry-server:<version>
```

## Scope

1. Configuration from the environment:
   - The config file is optional. When the file of `--config` does not exist (or a new flag or variable says "no file"), the server builds the config from defaults and environment variables. When the file exists, environment variables replace its values. Keep the old behavior for a stack with a file.
   - Cover at least: base URL, listen address, data directory (default `/data` in the image), the auth issuer, client id (default `perry`), client secret or a secret file, admin group, auth CA file, scopes if needed, the workspace image, the Docker network, the apps domain of the port proxy, the web directory (already `PERRY_WEB_DIR`). Use one clear naming scheme. A generic mapping (for example `PERRY_<SECTION>__<KEY>`) is acceptable if it is documented and tested; explicit names for the common settings are easier for users. Ask the codex planner.
   - Keep the existing variables working (`PERRY_EXECUTOR_LISTEN`, `PERRY_DEV_REGISTRY`, `PERRY_WORKSPACE_IMAGE`, `PERRY_RUNNER_IMAGE` and the others).
   - Do not log secret values.
2. The secrets key: when no key file is configured and `<data_dir>/secrets.key` does not exist, the server makes a new random 32-byte key there (mode 0600) and logs a warning to back it up apart from the database. A configured key file that is missing is still an error. Never make a new key when a database with encrypted secrets exists and the key is missing: that is an error with a clear message.
3. The Docker network: when the server runs in a container, it connects its own container to `[docker] network` at start (after `ensure_network`), unless it is already on it. The server reaches the workspace containers by name on that network. Find the own container id in a robust way (for example the hostname, `/proc/self/mountinfo` or `/proc/self/cgroup`), and log a clear warning if it cannot. Check whether the workspace containers also need to reach the server (for example a server URL in their environment), and make that work.
4. The image: make the default `CMD` work with no config file (for example `--config /etc/perry/perry-server.toml` only when that file exists), and set `PERRY_DATA_DIR=/data` or the same default. A compose stack that mounts the file must work as before.
5. Self-update: it needs the compose stack today. In the one-container mode, the server must say clearly that the self-update is not available (Settings > Instance > Updates and the API), and must not fail at start. A self-update for a plain container is out of scope; add it as a follow-up.
6. Docs:
   - New guide `docs/install-manual.md` for advanced users: the minimum command, the OIDC client block (link to `docs/authelia.md`), the reverse proxy needs (keep `Host`, WebSockets, no forward-auth), all environment variables in one table, the volumes and what to back up, and the optional parts: the executor listener (`PERRY_EXECUTOR_LISTEN` and a published port), the workspace port proxy, the dev registry. Say what this mode does not have (self-update).
   - `deploy/README.md`: a short pointer to the guide near the top.
   - `docs/authelia.md`: the environment variable names next to the TOML keys.

## Out of scope

- A self-update for a plain container.
- Changes to the compose stack or `setup.sh`, except what the image change needs.

## Acceptance criteria

- Unit tests: config from the environment only, a file plus environment values, the missing-key cases, the own container id parse.
- A live check with no compose file: start the server image with one `docker run` (own container name, own network name, own volume, own port) against an OIDC provider that you start for the test. Sign in, make a workspace, and check that its container starts and that the server reaches it. Remove everything after the check.
- `deploy/e2e.sh` passes (the compose stack still works).
- `scripts/check-all.sh` passes on Linux. The orchestrator runs it on macOS and Windows.

## Log

What I did:

- `config.rs`: `load_config(file, env)` builds the config from an optional TOML text and the environment. It edits a `toml::Table`, then parses once, so `deny_unknown_fields` and the section defaults stay. Without a file, `data_dir` is `/data` and `client_id` is `perry`. A file keeps its old rules. An empty variable counts as not set. Parse errors show the message only, never the source line or a value.
- Variables: `PERRY_BASE_URL`, `PERRY_LISTEN`, `PERRY_DATA_DIR`, `PERRY_SECRETS_KEY_FILE`, `PERRY_AUTH_{ISSUER,IDENTITY_ISSUER,CLIENT_ID,CLIENT_SECRET,CLIENT_SECRET_FILE,ADMIN_GROUP,CA_FILE,SCOPES}`, `PERRY_WORKSPACE_IMAGE` (and `PERRY_RUNNER_IMAGE`), `PERRY_NETWORK`, `PERRY_APPS_DOMAIN`, `PERRY_CONFIG`. The old variables work as before. Both secret variables together are an error.
- `secrets_key.rs`: a configured key file must exist. Without one, the key is `<data_dir>/secrets.key`. The server makes it (0600, temporary file and hard link, so no reader sees a partial file and no key is overwritten) and logs a warning to back it up. It refuses to make a key when the database has a row in `secrets`, or when it cannot check the database. `secrets_key_file` is now `Option<PathBuf>`.
- `docker/own_container.rs`: finds the own container from `/proc/self/mountinfo`, then `/proc/self/cgroup`, then `HOSTNAME`. Docker must confirm the id. `DockerApi::connect_to_network` is new (idempotent, handles the race). The server makes the network and joins it before the app starts. A failure is a warning. Workspace containers do not need the server address: the server connects to them.
- `main.rs`: `--config` is optional (`PERRY_CONFIG`). Without it the server reads `/etc/perry/perry-server.toml` if the file exists. An explicit missing path is an error.
- Image: no default `CMD`. The image does not set `PERRY_DATA_DIR`, because a variable would replace `data_dir` of a mounted file (the review found this). The default `/data` comes from the code.
- Self-update: the reason text now says that a single-container install has no self-update. `GET /admin/updates` answers 501 with that text (Settings shows it), and the start call answers 501.
- Docs: `docs/install-manual.md` (new), a pointer in `deploy/README.md`, the variable table in `docs/authelia.md`, notes in `docs/perry-server.example.toml`.
- Tests: config from the environment, file plus environment, secret hiding, the key cases (new, kept, configured missing, database with secrets, unreadable database, race), the own container parse, network join, and the update API reason.
- Checks: `scripts/check-all.sh` passed on macOS (the host of this run). `deploy/tests/*.test.sh` and `deploy/e2e.sh` passed. A live check passed: Authelia and Caddy from the compose stack as the fixture, the server as one `docker run` on its own network name, sign-in, a workspace that reached `running`, a project, the 501 text, and a restart that kept the key. I removed all containers, volumes, networks and images of the check.

What I did not do:

- I did not run `scripts/check-all.sh` on Linux or Windows. This run was on macOS.
- No self-update for a plain container.
- No variables for the other `[auth]`, `[docker]` and `[scheduler]` keys. Use a config file for them.
- I did not add a UI change. The Settings page shows the error text of the failed list call.

What the orchestrator must check:

- `scripts/check-all.sh` on Linux and Windows. `hard_link` in `secrets_key.rs` and the `0600` mode are Unix-first. Windows must pass the tests.
- That an existing stack (compose, mounted config file) starts with the new image. `deploy/e2e.sh` covers it.
- The Settings > Instance > Updates page in a single-container server shows the 501 text.

### Orchestrator checks after the merge

- `deploy/tests/*.test.sh`: all passed (28, 68, 51).
- `deploy/e2e.sh` (compose stack, image with no `CMD`): passed in 171 s.
- `scripts/check-all.sh` on Linux (dev workspace container): all steps ok except one test: `a_restart_during_a_turn_sends_exactly_one_continue_prompt` (`crates/perry-server/tests/app.rs`). It failed 1 of 3 times when run alone. The first prompt sometimes does not start with the "workspace container restarted" text. This test was flaky before WI-124. Follow-up below.
- Windows: not run. The Windows executor is offline.

## Follow-ups

- Fix the flaky test `a_restart_during_a_turn_sends_exactly_one_continue_prompt` (WI-112 continue logic or the test timing). It fails about 1 time in 3 on Linux.

- A self-update for a plain container (the server starts a helper that pulls the new image and recreates the container with the same `docker inspect` settings).
- Environment variables for more settings (`cookie_secure`, `allowed_origins`, `trusted_client_origins`, `idle_timeout_secs`, `cpus`, `memory`).
- A start test of the image with a read-only root file system and a non-root user.
