# WI-123: Use an existing OIDC provider and an existing reverse proxy

- Status: done
- Wave: 37
- Depends on: 114, 122
- Path: `deploy/` (`setup.sh`, `compose.yaml`, `update.sh`, `executor.sh`, `README.md`, `tests/`), `docs/authelia.md`, `docs/executors.md` (only the enrollment URL notes)
- Branch: ssttevee/external-auth-proxy

## Goal

Many home labs already have an OIDC provider (for example Authelia) and a reverse proxy that ends TLS (for example Caddy). Today `deploy/` always starts its own Authelia and its own Caddy, with a local CA. Make the bundled Authelia and the bundled Caddy optional. Keep the bundled mode as the default.

The example setup for the docs and the checks:

- The OIDC provider is an existing Authelia at `https://auth.example.org`. Perry is one more client.
- The reverse proxy is an existing Caddy, possibly on another host of the LAN. It ends TLS for `https://perry.example.org` and sends plain HTTP to the Perry host.
- The workspace port proxy (`[proxy] base_domain`, the wildcard `apps` hosts) is off.
- The dev profile (local registry) and the self-update with rollback must work in this setup, on a new host that has no images yet.

## Scope

1. `deploy/setup.sh`:
   - An option for an external OIDC provider (`--auth-url <issuer>`). Then the script makes no Authelia config, no sample users and no `passwords.txt`. It makes the client secret and its hash, and writes the client block for the Authelia config to `.generated/authelia-client.yml` (redirect URI, `two_factor`, PKCE S256, claims policy).
   - An option for an external reverse proxy (`--external-proxy`). Then the script makes no local CA and no certificates, and the stack has no Caddy. `base_url` has no port for 443. The server listener is published on `${PERRY_HTTP_BIND_ADDR}:${PERRY_HTTP_PORT}`.
   - `[proxy]` is written only when `PERRY_APPS_DOMAIN` is set. `auth.ca_file` is written only for a private CA (bundled mode, or `--auth-ca <pem>`).
   - The host checks match the mode. The options work with `--dev` and `--build`.
2. `deploy/compose.yaml`: Authelia, Caddy, the `depends_on` on them and the `ca.crt` mounts are optional. The way must work with `deploy/update.sh` (one `-f` file) and the rollback. An old `compose.env` keeps the bundled behavior with no edit. `deploy/e2e.sh` and `deploy/lan.sh` keep working in bundled mode. The Linux executor service works in all modes.
3. A documented bootstrap from a checkout on a new Linux host with the dev profile.
4. Docs: `deploy/README.md` (new sections), `docs/authelia.md`, `docs/executors.md`.

## Out of scope

- Moving the data of an old stack to a new host.
- The workspace port proxy in the external modes (documented, not tested).
- Changes to the server code.

## Acceptance criteria

- A test of `setup.sh` in the external modes, with no network.
- `docker compose config` renders all modes, and an old `compose.env` keeps Authelia and Caddy.
- `bash deploy/tests/update.test.sh` passes, with cases for the modes.
- A live sign-in in the mode `external` against a separate Authelia and Caddy.
- `deploy/e2e.sh` passes in bundled mode.

## Log

### What was done

- Compose: `compose.yaml` now has the network, the volumes, the secrets and the registry. It includes `compose.mode-${PERRY_MODE:-bundled}.yaml`. Each mode file takes services from `compose.common.yaml` with `extends`.
  - `bundled` (default): server, Authelia, Caddy, as before. A `compose.env` with no `PERRY_MODE` is bundled. The rendered config of the old file and the new file differs only in the order of two mounts. This holds with `COMPOSE_PROFILES=dev` too.
  - `external-auth`: server and Caddy. The server mounts the directory `.generated/auth-ca`.
  - `external`: server only. It publishes `${PERRY_HTTP_BIND_ADDR:-127.0.0.1}:${PERRY_HTTP_PORT:-8080}:8080`. The executor service enrolls at `${PERRY_PUBLIC_URL}` and has no CA setting.
- Why `include`: other ways fail with Compose 5.5. `depends_on` with `required: false` fails for an undefined service. An empty profile name stops working when `COMPOSE_PROFILES=dev` is set. `include` with an interpolated path works, and a mode file can reference the networks, volumes and secrets of `compose.yaml`. `update.sh` and the server give one `-f compose.yaml`, so they need no change.
- `setup.sh`: new options `--auth-url`, `--auth-ca`, `--external-proxy`. See the header of the script.
  - With `--auth-url`: no Authelia config, no sample users, no `passwords.txt`, no JWKS key. The script writes `.generated/authelia-client.yml` from the new template `authelia/client.yml.tmpl`.
  - With `--external-proxy`: no local CA, no certificates, no Caddy image pull. `base_url` is `https://$PERRY_DOMAIN` (public port `PERRY_PUBLIC_PORT`, default 443).
  - Host checks: the HTTP port (not the HTTPS port) in external mode, a warning for the loopback bind address, a check that Compose is 2.20.3 or newer, and a warning when the provider does not answer.
  - `--external-proxy` without `--auth-url` is an error: the bundled Authelia is served by the bundled Caddy.
- `executor.sh`: in mode `external` it uses `PERRY_PUBLIC_URL` and prints commands with no `--ca-cert`. `lan.sh` stops with a message when `PERRY_MODE` is not bundled.
- `e2e.sh`: it picks a free host port for the executor listener, so it works when another stack uses 7443.
- Docs: `deploy/README.md` sections 1d (existing OIDC provider and reverse proxy) and 1e (first start on a new host with the dev profile), and notes in 4, 4a and 5. `docs/authelia.md` section 8. `docs/executors.md` (enrollment note).
- Tests: new `deploy/tests/setup.test.sh` (68 checks) and `deploy/tests/compose.test.sh` (28 checks with `docker compose config`). New cases in `update.test.sh` (mode lines stay after an update and a rollback; an old env gets no `PERRY_MODE`).

### Checks

- `update.test.sh`: 51 passed. `setup.test.sh`: 68 passed. `compose.test.sh`: 28 passed. Also after the merge.
- `deploy/e2e.sh` (bundled): passed, also after the merge.
- Live check on macOS (OrbStack, Compose 5.5, arm64), mode `external`: Perry in its own compose project against a separate Authelia and Caddy in another project, with a private CA through `--auth-ca`. Only `perry-server` ran. The server read the OIDC metadata through the external Caddy, and a scripted sign-in returned an admin user. For the script, the test Authelia used `one_factor` and `consent_mode: implicit`. All containers, volumes and networks of the check were removed.
- No Rust code changed, so `scripts/check-all.sh` was not run.
- Review by a codex child (gpt-6.1-terra): one finding (section 1e must point to the provider and proxy steps). Fixed.

### What was not done

- No test on a Linux x86_64 host and no test with Compose older than 5.5. `include` needs 2.20.3.
- The executor container in mode `external` was not started live (it needs a public certificate for the enrollment). The compose config and the printed commands are tested.
- `deploy/lan.sh` was not run live. It only got a guard and one new `sed` line.
- Bundled Authelia with an external proxy is not supported.
- The self-update was not run live in mode `external`. The shell test covers the env file and the rollback.
- `scripts/dev/images.sh --push --tag dev` on a host was checked with `--dry-run` only. The push comes from the Docker daemon of the host, so the BuildKit container does not need `localhost:5050`.

## Follow-ups

- Run the first deploy in mode `external` on a Linux x86_64 host (README 1d and 1e), and the first self-update from the dev workspace there. Also start `deploy/executor.sh linux` in that mode.
- Decide if `PERRY_HTTP_BIND_ADDR` must default to a LAN address. The default is the loopback, and `setup.sh` warns.
- Support the bundled Authelia with an external proxy (publish Authelia on a port, a second site block in the external proxy).
- `lan.sh` for the mode `external-auth` (it edits the Authelia config today).
- Put the host defaults of `scripts/dev/images.sh` (registry `localhost:5050`, cache directory) behind a `--host` option, so that the bootstrap needs fewer variables.
