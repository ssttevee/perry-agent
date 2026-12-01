# WI-124: Run the server as one container

- Status: in-progress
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

## Follow-ups
