# Perry stack

This directory holds a `docker compose` stack for a home lab. It has three services:

- `perry-server`: the Perry server. It manages the workspace containers through the Docker socket of the host.
- `authelia`: the OIDC provider. Users are in a file. Optional: section 1d uses an existing Authelia.
- `caddy`: the reverse proxy. It ends TLS for the main host, the Authelia host and the wildcard proxy hosts. Optional: section 1d uses an existing reverse proxy.

To run the server as one container with no compose file and no setup script (you have an OIDC provider and a reverse proxy), see [docs/install-manual.md](../docs/install-manual.md).

The default is the bundled mode: the stack has all three services. `PERRY_MODE` in `.generated/compose.env` selects the mode (section 1d).

Perry creates the workspace containers itself. They are not in the compose file. They join the Docker network of the stack. The server reaches them as `perry-ws-<id>:7070`.

| File | Use |
|---|---|
| `compose.yaml` | The network, the volumes, the secrets and the registry. It includes one mode file. It uses the release images. |
| `compose.common.yaml`, `compose.mode-bundled.yaml`, `compose.mode-external-auth.yaml`, `compose.mode-external.yaml` | The services. `PERRY_MODE` selects the mode file (section 1d). Do not use them alone. |
| `compose.build.yaml` | Only in a checkout. It builds the server image and the executor image (section 1a). |
| `Caddyfile` | The routes of the reverse proxy. |
| `setup.sh` | Checks the host, pulls the images, and makes keys, a local CA, certificates and the config files in `deploy/.generated`. |
| `VERSION` | Only in the release archive. It sets `PERRY_VERSION` for `setup.sh`. |
| `executor.sh` | Makes an enrollment token, starts the Linux executor container (profile `executors`), prints the macOS commands. See `docs/executors.md`. |
| `lan.sh` | Turns LAN mode on and off, so that a phone can open the stack (section 2). |
| `authelia/*.tmpl` | Templates for the Authelia config, the sample users and the client block for an existing Authelia. |
| `tests/` | Shell tests for `setup.sh`, `update.sh` and the modes of `compose.yaml`. No Docker daemon and no network are needed. |
| `e2e.sh` | The end-to-end test. It starts its own copy of the stack, and removes it. Only in a checkout. |
| `e2e/` | Test-only files: the workspace image with the fake pi, and the WebSocket probe. Only in a checkout. |
| `../docker/server/Dockerfile` | The server image. Only in a checkout. |

The names in this guide (server, workspace container, executor) are in [docs/concepts.md](../docs/concepts.md).

## 1. First run (release archive)

### What you need

- A host with Docker Engine 24 or newer and Compose v2 (2.20.3 or newer, because `compose.yaml` uses `include`). The host needs 2 CPUs, 4 GB RAM and 20 GB of free disk.
- Permission to run privileged containers. The workspace container (the container of a workspace) runs Docker inside.
- `openssl` and `curl`.

`setup.sh` checks all of this and prints one fix for each problem.

### Steps

1. Download the archive from the release page, and unpack it:

   ```sh
   curl -fLO https://github.com/ssttevee/perry-agent/releases/download/v0.0.1/perry-deploy-0.0.1.tar.gz
   tar xzf perry-deploy-0.0.1.tar.gz
   cd perry-deploy-0.0.1
   ```

2. Run the setup. It checks the host, pulls the images (server, workspace container, Authelia, Caddy) and makes the keys and the config in `.generated`:

   ```sh
   ./setup.sh
   ```

   The setup does not change anything on the host if a check fails. Use `./setup.sh --check` to run only the checks. Use `--skip-pull` if the images are already local. The script keeps existing files. Use `--force` to make new keys and new passwords.

3. Start the stack:

   ```sh
   docker compose --env-file .generated/compose.env up -d
   ```

4. Open `https://perry.localhost:8443`. The browser warns about the certificate, because a local CA signed it. Trust `.generated/tls/ca.crt` or accept the warning.
5. Sign in as `alice` with the password in `.generated/passwords.txt`. Alice is an administrator. `bob` is a second sample user.
6. Make a workspace. The server starts its workspace container. The image `perry-workspace` is already local, so the first start is fast.

The stack on port 8443 is for one machine. Use the next sections to reach it from a phone, or to use a real domain:

- LAN mode (a phone on the same network): section 2.
- A real domain with a public certificate: section 4.
- Executors on other machines: section 4a and [docs/executors.md](../docs/executors.md).

### Settings

| Variable | Default | Use |
|---|---|---|
| `PERRY_VERSION` | `VERSION` file | The release of the images. |
| `PERRY_HTTPS_PORT` | `8443` | The HTTPS port on the host. |
| `PERRY_EXECUTOR_PORT` | `7443` | The host port of the private executor listener. |
| `PERRY_DOMAIN` | `perry.localhost` | The main host name. |
| `PERRY_PUBLIC_PORT`, `PERRY_HTTP_BIND_ADDR`, `PERRY_HTTP_PORT`, `PERRY_APPS_DOMAIN` | `443`, `127.0.0.1`, `8080`, none | Only with `--external-proxy` (section 1d). |
| `PERRY_PROJECT`, `PERRY_NETWORK` | `perry`, `perry-net` | The compose project and the Docker network. Change them to run a second stack. |
| `PERRY_SERVER_IMAGE`, `PERRY_WORKSPACE_IMAGE`, `PERRY_EXECUTOR_IMAGE` | `ghcr.io/ssttevee/perry-*:<version>` | Use other images. |

Set the variables when you run `./setup.sh`. The script writes them to `.generated/compose.env`, and the compose file reads them from there.

### Upgrade to a new release

Unpack the new archive in a new directory. Keep using the old `.generated` directory: `PERRY_GEN_DIR` in its `compose.env` is an absolute path to it. In `.generated/compose.env`, set `PERRY_VERSION`, `PERRY_SERVER_IMAGE` and `PERRY_EXECUTOR_IMAGE` to the new version. In `.generated/perry-server.toml`, set `workspace_image` to the new version. Then run `docker compose --env-file <old directory>/.generated/compose.env up -d` in the new directory. Section 4 ("Upgrade") explains how the workspace containers change to the new image.

### If the workspace container image is missing

The config key is `workspace_image`. The old key `runner_image` and the setting `PERRY_RUNNER_IMAGE` still work. The server logs a warning for the old key. A config with both keys is an error.

The server pulls `[docker] workspace_image` when it is not local. This happens at the server start and before the server makes a workspace container. If the pull fails (no network, wrong name, no access), the server logs `cannot pull the workspace image` with the reason. The workspace container state of the workspace is `error`. The next start of the workspace tries the pull again. Without `workspace_image` in the config, a release server uses `ghcr.io/ssttevee/perry-workspace:<server version>`. A debug build, or a version with a suffix such as `-dev`, uses the local image `perry-workspace:dev`.

## 1a. Build from a checkout (development)

The rest of this guide writes the paths of a checkout (`deploy/setup.sh`, `deploy/.generated`). In the unpacked release archive, you are already in `deploy`: leave out the prefix `deploy/`.

You need Docker with Compose v2, `openssl` and `curl`. Run all commands from the repository root.

1. Build the workspace image (about 1.6 GB):

   ```sh
   docker build -f docker/runner/Dockerfile -t perry-workspace:dev .
   ```

2. Make the keys and config. `--build` selects the dev image names (`perry-server:dev`, `perry-workspace:dev`, `perry-executor:dev`) and does not pull them. Do not run this step twice by mistake: it keeps the existing files unless you use `--force`.

   ```sh
   deploy/setup.sh --build
   ```

   The script makes `deploy/.generated`. The directory has the secrets key, the OIDC client secret, a local CA, the certificates, the Authelia config and the sample users `alice` (admin) and `bob`. The passwords are in `deploy/.generated/passwords.txt`. Git ignores the directory.

3. Build and start the stack. The generated `perry-server.toml` sets `auth.ca_file` to the local CA. The second compose file builds the images from the checkout:

   ```sh
   docker compose -f deploy/compose.yaml -f deploy/compose.build.yaml \
     --env-file deploy/.generated/compose.env up -d --build
   ```

   You can also build the images yourself and use only `compose.yaml`, with `PERRY_SERVER_IMAGE=perry-server:dev deploy/setup.sh`.

4. Open `https://perry.localhost:8443`. Your browser warns about the certificate. Trust `deploy/.generated/tls/ca.crt` or accept the warning. Sign in as `alice` with the password from `passwords.txt`.

### Host names without DNS changes

The test domain is `perry.localhost`. These names are in use:

| Name | Use |
|---|---|
| `perry.localhost` | Perry (web, API, WebSocket). |
| `auth.perry.localhost` | Authelia. |
| `<port>--<workspace-slug>.apps.perry.localhost` | A dev server of a workspace (the port proxy). |

Names that end in `.localhost` resolve to the loopback address in current browsers and in current `curl`. You do not edit `/etc/hosts`. If your tool does not resolve them, use `curl --resolve` (the test script does this) or add the names to `/etc/hosts` yourself.

Containers on the stack network cannot use the loopback rule. Caddy has the network aliases `perry.localhost` and `auth.perry.localhost`, so the server reaches Authelia with the same name and port as the browser. Because of this, Caddy listens on the same port inside the network as the host publishes (`PERRY_HTTPS_PORT`). The default is 8443.

`setup.sh` refuses to write into a directory that it did not make. It also refuses a `PERRY_GEN_DIR` inside the repository (except the default), because the Docker build context would then contain the secrets.

`setup.sh` makes the names for the local domain only. Use `lan.sh` (section 2) to add a LAN name later.

Settings for `setup.sh` (environment variables): `PERRY_VERSION`, `PERRY_DOMAIN`, `PERRY_HTTPS_PORT`, `PERRY_PUBLIC_PORT`, `PERRY_HTTP_BIND_ADDR`, `PERRY_HTTP_PORT`, `PERRY_APPS_DOMAIN`, `PERRY_EXECUTOR_PORT`, `PERRY_REGISTRY_PORT`, `PERRY_NETWORK`, `PERRY_PROJECT`, `PERRY_WORKSPACE_IMAGE`, `PERRY_SERVER_IMAGE`, `PERRY_EXECUTOR_IMAGE`, `AUTHELIA_IMAGE`, `CADDY_IMAGE`. Read the header of the script.

### Stop and remove

```sh
docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env down       # keep the data
docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env down -v    # remove the stack volumes
```

`down` does not remove the workspace containers or the workspace volumes. Compose does not know them. Delete a workspace in Perry to remove its container and its volumes. To find what is left:

```sh
docker ps -a --filter label=perry.workspace
docker volume ls --filter label=perry.workspace
```

Remove the workspace containers before you remove the network (`docker rm -f -v <name>`).

## 1b. Dev registry (the dev profile)

The dev profile adds a local image registry to the stack. Use it in the dev workspace (design-v8, section 5): an agent builds all Perry images in a workspace container and pushes them to the registry. The host Docker pulls them from there. A dev build is not a release (see `docs/release.md`).

Turn it on:

```sh
deploy/setup.sh --dev           # a new stack: also writes COMPOSE_PROFILES=dev
```

For a stack that exists, add these lines to `deploy/.generated/compose.env` by hand. `setup.sh` does not change an existing directory.

```sh
COMPOSE_PROFILES=dev
PERRY_DEV_REGISTRY=perry-registry:5000
PERRY_DEPLOY_DIR=<the absolute path of the deploy directory>
```

Then run `docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env up -d`. A command with `--profile` (for example `deploy/executor.sh`) ignores `COMPOSE_PROFILES`. Add `--profile dev` to such a command if it must also manage the registry.

How it works:

- The service `registry` (`registry:3.0.0`) stores the images in the volume `perry-registry`. Tag deletion is on.
- The host port is `127.0.0.1:5050` (`PERRY_REGISTRY_PORT` changes it). Docker trusts `localhost` registries over HTTP. There is no authentication, so keep the port on the loopback.
- On the stack network, the registry has the name `perry-registry:5000`. The workspace containers join that network, so they reach it by name.
- The server gives `PERRY_DEV_REGISTRY` to each new workspace container. `entrypoint.sh` then starts `dockerd` with `--insecure-registry perry-registry:5000`. A workspace container that exists before the change does not get the variable. Use "Recreate" in Settings > Workspace > General.

Use it:

```sh
# In the workspace container (the repository is /ws/...):
scripts/dev/images.sh --push                 # tag dev-<sha>[-dirty]
# On the host:
docker pull localhost:5050/perry-server:dev-<sha>
# Remove old tags (keeps the 5 newest of each image). Run it on the host:
scripts/dev/registry-gc.sh --registry localhost:5050
```

Do not push while `registry-gc.sh` runs. In a workspace container, the script deletes the tags only and prints the command for the garbage collection, because that container has its own Docker.

## 1c. Self-update with rollback

A server that runs as one container (no Compose, [docs/install-manual.md](../docs/install-manual.md), section 8) updates itself in the same way, with a helper container instead of `update.sh`. The rest of this section is for the Compose stack.

An instance admin can update the stack from Perry itself (design-v8, section 7). The update changes the server and the Linux executor container, and then moves the workspaces to the new workspace image. It rolls back when the new server does not start.

Ways to start it:

- Settings > Instance > Updates: type a tag or a full server image name, and click "Update" two times.
- `POST /api/v1/admin/update` with `{ "tag": "dev-1a2b3c4" }`, or with `server_image`, `workspace_image` and `executor_image`. A `tag` value with `/` or `:` is a server image name. `GET /api/v1/admin/updates` lists the updates.
- The agent tool `perry_update` (sessions of an instance admin). The agent ends its turn after the call. Perry sends the result to the session as a message that starts with `[Perry]`.

A tag means `<registry>/perry-server:<tag>`, `perry-workspace:<tag>` and `perry-executor:<tag>`. The registry is `localhost:5050` with the dev profile (`PERRY_UPDATE_REGISTRY` changes it), or `ghcr.io/ssttevee` without it. The images of the tag must exist. The server pulls them with the Docker of the host before it changes anything.

A full image name does not pull when the image is local. Use this for a dev build that you copy with `docker save` and `docker load` (no registry). The server finds the workspace and executor images with the same name pattern and the same tag, and it pulls only an image that is missing. If the pull fails, the update stops before the first change. The server refuses an update to an image that has the same image ID as the server that runs now. See `docs/install-manual.md`, section 8, "Update to a local image".

What the stack needs (`deploy/setup.sh` and `deploy/compose.yaml` do this):

- `PERRY_DEPLOY_DIR` in `.generated/compose.env`: the absolute deploy directory on the host. The updater container mounts it at the same path, so Compose resolves the relative paths. Without this value, the server reads the Compose labels of its own container.
- The directory `.generated/update` (mounted at `/var/lib/perry/update` in the server). It holds the files of the updates.
- The Docker socket in the server container, as before.
- The updater image `docker:27.5.1-cli` (`PERRY_UPDATER_IMAGE` changes it). The server pulls it from Docker Hub.

For a stack that exists, set `PERRY_DEPLOY_DIR` in `compose.env`, make `.generated/update`, and start the new server once with `docker compose ... up -d`. The first update needs the server of this version.

What happens, in this order:

1. The server pulls the images, writes the update to the database, and makes the database copy `perry.db.pre-<id>` in the data volume.
2. The server starts the updater container. It runs `deploy/update.sh <id>`: it writes the new image names in `compose.env` (the old file is kept in `.generated/update/<id>.env.prev`), runs `docker compose up -d perry-server`, and waits up to 120 seconds until the new container runs with the new image and `/api/v1/version` answers.
3. On a failure it stops the server, puts back `compose.env` and the database copy, starts the old server, and writes `.generated/update/<id>.result`.
4. The server that starts (new, or old after a rollback) reads the result and sets the update to `done` or `rolled_back`. It moves the workspaces to the new image, and puts the old image back for a workspace that does not start. Then it tells the session.

The log is `.generated/update/<id>.log`. If the updater stops in the middle, the server runs `deploy/update.sh --resume <id>` at its next start. An update that does not finish in 10 minutes is `failed`.

Test `update.sh` without Docker: `bash deploy/tests/update.test.sh`.

## 1d. Use an existing Authelia and reverse proxy

The bundled Authelia and the bundled Caddy are optional. Use this section when the host already has an OIDC provider (Authelia) and a reverse proxy that ends TLS. The example in this section:

- Authelia runs at `https://auth.example.org`. It has its own users and its own config. Perry is one more client.
- A Caddy on another host of the LAN ends TLS for `https://perry.example.org` with a public certificate. It sends plain HTTP to the Perry host.
- The workspace port proxy is off.

### The modes

`setup.sh` writes the mode to `PERRY_MODE` in `.generated/compose.env`. `compose.yaml` includes the mode file `compose.mode-<mode>.yaml`.

| Mode | Option of `setup.sh` | Services | Notes |
|---|---|---|---|
| `bundled` | none (default) | server, Authelia, Caddy | Sample users, local CA. A `compose.env` without `PERRY_MODE` is `bundled`. |
| `external-auth` | `--auth-url <url>` | server, Caddy | The OIDC provider is an existing one. Caddy and the local CA stay. |
| `external` | `--auth-url <url> --external-proxy` | server | The reverse proxy is an existing one. The server publishes its HTTP listener. |

An existing stack needs no change: its `compose.env` has no `PERRY_MODE`, so it stays bundled. `deploy/update.sh` and the rollback use the one file `compose.yaml` and the `compose.env` of the stack. They need no mode setting. The mode files must stay in the deploy directory.

`--external-proxy` needs `--auth-url`. The bundled Authelia is served by the bundled Caddy, so it cannot run without it. `deploy/lan.sh` works only in the bundled mode. The mode `external-auth` makes the host `auth.<domain>` in Caddy. Nothing uses this name.

### Options and settings

| Option or variable | Use |
|---|---|
| `--auth-url <url>` | The issuer URL of the existing Authelia (`https://...`, no path). |
| `--auth-ca <pem>` | The CA file of the provider. Use it only when the provider has a certificate from a private CA. The script copies the file to `.generated/auth-ca/ca.pem` and sets `auth.ca_file`. Without it, the server trusts the system CA store only. |
| `--external-proxy` | No Caddy, no local CA, no certificates. |
| `PERRY_DOMAIN` | The public host name of Perry, for example `perry.example.org`. |
| `PERRY_PUBLIC_PORT` | The public HTTPS port of the proxy. Default `443`. `base_url` has no port for 443. |
| `PERRY_HTTP_BIND_ADDR` | The host address of the HTTP listener of the server. Default `127.0.0.1`. |
| `PERRY_HTTP_PORT` | The host port of that listener. Default `8080`. |
| `PERRY_APPS_DOMAIN` | The domain of the workspace port proxy. Default: none, and the script writes no `[proxy]` section. |

The default address `127.0.0.1` is safe, but a Caddy on another host cannot reach it. Set `PERRY_HTTP_BIND_ADDR` to the LAN address of the Perry host. The listener serves plain HTTP and the whole Perry API. Use a LAN that you trust, or a firewall rule that allows only the host of Caddy.

### Steps for the example

1. On the Perry host, make sure that it resolves `auth.example.org` and reaches it on port 443. The server reads the OIDC metadata at its start, and it calls the token endpoint of Authelia. The server fails to start when Authelia does not answer. `setup.sh` warns about this. Check by hand:

   ```sh
   curl -fsS https://auth.example.org/.well-known/openid-configuration | head -c 200
   ```

2. Run the setup. Use the LAN address of the Perry host for `PERRY_HTTP_BIND_ADDR`:

   ```sh
   PERRY_DOMAIN=perry.example.org \
   PERRY_HTTP_BIND_ADDR=<lan address of the Perry host> \
   deploy/setup.sh --auth-url https://auth.example.org --external-proxy
   ```

   The script makes no Authelia config, no sample users and no `passwords.txt`. It makes the client secret (`.generated/oidc-client-secret`) and the file `.generated/authelia-client.yml`. Add `--dev --build` for the dev stack (section 1e). Add `--auth-ca <pem>` when Authelia has a private CA.

3. Add the client to Authelia. The file `.generated/authelia-client.yml` has two blocks: the entry `claims_policies.perry` and the client `perry`. Merge them into `identity_providers.oidc` in the configuration file of Authelia. The client uses `two_factor`, PKCE `S256`, and the redirect URI `https://perry.example.org/api/v1/auth/callback`. Authelia needs a second factor for the user, and a notifier for the setup of it.

4. Make the group `perry-admins` in Authelia, and add the admins to it. An administrator of Perry is a member of this group (`admin_group` in `perry-server.toml`).

5. Restart Authelia. It reads its configuration at start only. Without the restart, the sign-in fails with `invalid_client`.

6. Add a site block to the Caddyfile of the existing Caddy, and reload Caddy:

   ```
   perry.example.org {
   	reverse_proxy <lan address of the Perry host>:8080
   }
   ```

   Caddy keeps the `Host` header and sets `X-Forwarded-For`, `X-Forwarded-Proto` and `X-Forwarded-Host`. WebSocket upgrades work with no extra setting. The Perry host must allow the connection from the Caddy host to the port 8080.

7. Start the stack and open `https://perry.example.org`:

   ```sh
   docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env up -d
   ```

### No forward-auth in front of Perry

Do not put Perry behind the forward-auth (the `forward_auth` or `authz` endpoint) of Authelia. Perry does its own sign-in with OIDC. A forward-auth gate also blocks the clients that have no browser session. Let these paths pass without the gate, if a gate is in front of the whole site:

- `/executor/connect` (the WebSocket of an executor, signed with its key).
- `POST /api/v1/executors/enroll` (the enrollment, with a one-time token).
- `/api/v1/auth/*` (the sign-in, the callback and the desktop token).
- `/api/v1/*` with an `Authorization: Bearer` header (the desktop app and the API).
- The WebSocket of the client, and `/` with the web app files.

This is the same as no gate for the whole host. The simple rule is: no forward-auth rule for the Perry host.

### Size limit of a session import

The server accepts an import bundle up to 256 MiB. To change the limit, set `max_import_bytes` (in bytes) in the `[api]` section of `perry-server.toml`, or set `PERRY_API_MAX_IMPORT_BYTES` in the environment of the server container. The variable replaces the file. The value 0 is not allowed. The route writes the body to a temporary file, so the server needs free disk space of the size of the bundle, and the workspace volume needs the same space while the import runs. A workspace container with an older runner image keeps a limit of 256 MiB for one session file: recreate it to use the new limit. See `docs/install-manual.md`.

### Executors

The Linux executor container (`deploy/executor.sh linux`) enrolls through the public URL (`PERRY_PUBLIC_URL`, here `https://perry.example.org`) with the system CA store, and then connects to `http://perry-server:7443` on the stack network. The container must resolve the public name. `deploy/executor.sh macos` prints the commands for the public URL, with no `--ca-cert`.

Executors on other machines have two ways:

- The public URL through Caddy. No extra setting. The certificate is public, so no CA file is needed.
- The private listener on a LAN address. Set `PERRY_EXECUTOR_BIND_ADDR` in `.generated/compose.env` to the LAN address, start the stack again, and set `server_url = "http://<lan address>:7443"` in the executor config. Do not publish the port on an untrusted network.

### The workspace port proxy

The proxy is off unless you set `PERRY_APPS_DOMAIN`. To turn it on, make the DNS name `*.<apps domain>`, a wildcard certificate, and a site block `*.<apps domain> { reverse_proxy <lan address of the Perry host>:8080 }` in Caddy. The server rejects an apps domain that is the main host or a parent of it. See section 4.

### Check the result

```sh
docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env ps       # only perry-server (and the registry)
docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env config --services
curl -fsS http://<lan address of the Perry host>:8080/api/v1/version
```

## 1e. First start on a new host with the dev profile

The host has no images yet. Build all images on the host, push them to the local registry, and start the stack. The first self-update (section 1c) from the dev workspace then works. This needs `git`, Docker Engine 24 or newer with the `buildx` plugin, Compose 2.20.3 or newer, `openssl` and `curl`. A cold build takes a long time and needs about 25 GB of disk.

```sh
git clone https://github.com/ssttevee/perry-agent.git && cd perry-agent

# 1. The config. --dev adds the registry. --build uses the image names perry-*:dev.
PERRY_DOMAIN=perry.example.org PERRY_HTTP_BIND_ADDR=<lan address of the Perry host> \
  deploy/setup.sh --auth-url https://auth.example.org --external-proxy --dev --build

# 2. Start only the registry (127.0.0.1:5050 on the host).
docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env up -d registry

# 3. Build the images and push them. The tag "dev" gives perry-server:dev, perry-workspace:dev,
#    perry-executor:dev and perry-workspace-dev:dev, the names of --build.
PERRY_DEV_REGISTRY=localhost:5050 PERRY_BUILDKIT_CACHE="$HOME/.cache/perry-buildkit" \
  scripts/dev/images.sh --push --tag dev

# 4. Do the steps 3 to 6 of section 1d first (the client in Authelia, the group, the restart of
#    Authelia, the site block in Caddy). Then start the stack.
docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env up -d
```

Notes:

- `scripts/dev/images.sh` builds with `docker buildx build --load` in a BuildKit container, and then the Docker daemon of the host tags and pushes the images. So the BuildKit container does not need to reach `localhost:5050`. This is the reason for `PERRY_DEV_REGISTRY=localhost:5050` on the host (in a workspace container it is `perry-registry:5000`).
- `PERRY_BUILDKIT_CACHE` is a directory on the host. The default `/ws/cache/buildkit` is for a workspace container.
- Do steps 1 to 4 once. Later builds run in the dev workspace: `scripts/dev/images.sh --push` and the `perry_update` tool.
- In Perry, make a dev workspace with the image `perry-workspace-dev:dev`. `deploy/executor.sh linux` builds the executor image again from the checkout, because its tag is `:dev`.
- A first update needs the registry tags of the new build. Build with another tag (the default is `dev-<sha>`), so the update has a new version to run.
- To use a release instead of a dev build, leave out `--dev --build` and the steps 2 and 3.

## 2. Test on a phone (LAN mode)

By default the proxy listens on loopback only, and Authelia needs a host name for its cookies. A phone cannot use `perry.localhost`. LAN mode gives the same stack a second name that a phone can resolve, and it publishes the ports on the LAN address. It keeps the database, the users, the sessions of the workspace containers and the CA.

### How it works

- The name is `perry.<ip with dashes>.sslip.io`, for example `perry.192-168-1-20.sslip.io`. The public DNS service sslip.io returns the IP address from the name. `auth.<name>` and `<port>--<slug>.apps.<name>` resolve too. The phone needs internet DNS and no router change.
- The stack answers one name at a time. `lan.sh on` changes the server config (`base_url`, `auth.issuer`, `proxy.base_domain`), the Authelia config, the compose settings and the server certificate. Then it restarts the stack. `lan.sh off` restores the local settings. The server and Authelia support only one public origin, so both names at once would need a large server change.
- Your user identities stay the same. The server key of a user is the pair issuer and `sub`, and the issuer URL contains the host name. In LAN mode the server setting `auth.identity_issuer` keeps the local issuer in the user key. The server still checks the real issuer of each ID token. Authelia gives the same `sub` for both names.
- Authelia keeps both names: the script adds a second session cookie domain and a second redirect URI in a marked block (`# perry-lan-begin`). `lan.sh off` removes the block.
- The script makes a new server certificate from the same CA. It covers the local names and the LAN names. The CA is the same, so the Mac keeps its trust. The script stops if the CA expires in less than 2 days. The CA and the certificate are valid for 30 days.
- Caddy serves the public CA certificate on a plain HTTP port (default 9080) at `/perry-ca.crt` only. Other paths give 404. The CA key is never served.
- mDNS (`<host>.local`) is not used. macOS announces only the host name, not subdomains such as `auth.<host>.local`, and Perry needs the `auth.` and `apps.` names.

### Turn it on

1. Connect the Mac and the phone to the same Wi-Fi network. Do not use a guest network: it can block traffic between devices.
2. Run:

   ```sh
   deploy/lan.sh on
   ```

   The script finds the address of `en0` (`PERRY_LAN_IFACE=en1 deploy/lan.sh on` uses another interface). It prints the URL, the CA download URL and the SHA-256 fingerprint of the CA. Use `PERRY_LAN_DOMAIN=perry.home.example deploy/lan.sh on` for a name in your router DNS. The names `auth.<name>` and `*.apps.<name>` must point to the same address.
3. If macOS asks whether Docker (OrbStack) can accept incoming connections, allow it.
4. Open `http://<lan-ip>:9080/perry-ca.crt` on the phone to get the CA file. Plain HTTP does not prove who sent the file. Compare its SHA-256 fingerprint with the fingerprint that the script printed (`openssl x509 -in deploy/.generated/tls/ca.crt -noout -fingerprint -sha256`).
5. Trust the CA on the phone:
   - iOS: open the file in Safari and allow the profile download. Then open Settings, "Profile Downloaded", and install it. Then open Settings > General > About > Certificate Trust Settings, and turn on full trust for "Perry local test CA".
   - Android: open Settings, search for "CA certificate" (Security > Encryption & credentials > Install a certificate > CA certificate). Pick the file and confirm the warning. Chrome then trusts it. Some Android versions need a PIN or screen lock first.
6. Open the URL that the script printed. Sign in as `alice` or `bob` (passwords in `deploy/.generated/passwords.txt`). The first sign-in after a switch needs a new login: old browser sessions on the other name do not apply.
7. Check the state at any time with `deploy/lan.sh status`.

### Turn it off

```sh
deploy/lan.sh off
```

The ports listen on loopback only again, and `https://perry.localhost:<port>` works as before. LAN mode exposes the test stack to every device that can reach the Mac. Turn it off when you finish. If the IP address of the Mac changes, run `deploy/lan.sh on` again.

### Phone browser needs

The web client is `perry-ui` built for the browser with `gpui_web`. It renders with `wgpu`, which uses WebGPU and falls back to WebGL 2 (the crate has the `webgpu` and `webgl` features). The phone browser needs one of them: Safari on iOS 17 or newer, or Chrome on Android. If the page stays blank, check the browser console, or try another browser.

### Problems

- The name does not resolve: some routers block DNS answers with a private address (DNS rebinding protection). Allow `sslip.io` in the router, set another DNS server on the phone, or use `PERRY_LAN_DOMAIN`.
- The phone cannot connect: check that the Mac firewall allows OrbStack, and that `deploy/lan.sh status` shows the LAN address.
- Dev servers of a workspace work only through the `apps.<name>` host. They need the wildcard name to resolve too.

## 3. The end-to-end test

```sh
deploy/e2e.sh
```

The script uses a free port from 18443, a new network and a new compose project. It does not touch your own stack. It does these steps:

1. Builds three images: the server (with the local CA switch), the workspace image, and the workspace image with the fake pi (`deploy/e2e/Dockerfile.runner`). The fake pi is the example `fake_pi` of `perry-runner`. The test needs no model key.
2. Runs `setup.sh` into a scratch directory, and starts the stack.
3. Signs in as `alice` through Authelia: Perry redirect, Authelia flow id, first factor, authorization, callback. It checks the `perry_session` cookie and `/me`.
4. Creates a workspace (the server starts a workspace container), a project (`git init` in the workspace container) and a session. It sends a prompt.
5. Reads the events over the client WebSocket (a Node probe in a container) and the entries over REST.
6. Writes a workspace config file and checks `x-perry-sync: ok` and the file in the workspace container.
7. Starts `python3 -m http.server 3000` in the workspace container and opens it through the proxy host. It checks that a request without a cookie gets no content.
8. Checks that a second user (`bob`) cannot see the workspace.
9. Deletes the workspace through the API, then removes the stack, the network and the images that it built. It checks that nothing is left.

Environment variables:

| Variable | Use |
|---|---|
| `PERRY_E2E_PORT` | HTTPS port on 127.0.0.1. |
| `PERRY_E2E_DOMAIN` | Main host name. Default `perry.localhost`. |
| `PERRY_E2E_RUNNER_BASE` | An existing workspace image (for example `perry-workspace:dev`) as the base. This skips the workspace image build. |
| `PERRY_E2E_KEEP=1` | Keep the stack for debugging. You must remove it by hand. |

The test needs network access (image pulls and crates). The script leaves the pulled Authelia and Caddy images in the local cache. It removes the images that it built.

## 4. Real use in a home lab

The generated files are for tests and trials. For a real lab, change these points.

### Domain and DNS

- Pick a base domain, for example `lab.example.org`. Make three DNS names that point to the host: `perry.lab.example.org`, `auth.lab.example.org` and the wildcard `*.apps.lab.example.org`.
- Run `PERRY_DOMAIN=lab.example.org PERRY_HTTPS_PORT=443 deploy/setup.sh` to get a start, and then edit the files. Or write the files yourself: use the `.tmpl` files and `docs/authelia.md` as the guide.
- Keep the proxy domain (`apps.…`) out of the cookie domain of Authelia. The sample sets the Authelia cookie domain to the Authelia host only. If the cookie domain is a parent of the proxy domain, the browser sends the Authelia session cookie to the dev servers of the workspaces. Workspace code could then read it.
- Keep the proxy domain a separate branch from the main host. The server rejects a proxy domain that is the main host or a parent of it.

### TLS

The proxy needs a certificate for the three names, including the wildcard. A wildcard certificate needs the DNS challenge. Build Caddy with the DNS module of your DNS provider, and replace the `tls` snippet in `Caddyfile`:

```
(tls) {
	tls {
		dns <your-provider> {env.DNS_API_TOKEN}
	}
}
```

Remove the `ca_file` line from the `[auth]` section of `perry-server.toml`. Then the server trusts only the system CA store, which holds the public CAs. If Authelia has a certificate from a private CA, set `auth.ca_file` to a PEM file with that CA. The server trusts the system roots and this file. Only the OIDC client uses the file. Keep `PERRY_HTTPS_PORT=443`. Set `PERRY_BIND_ADDR=0.0.0.0` (or a LAN address) to publish the port beyond loopback. If you have a reverse proxy and an OIDC provider already, use section 1d instead.

An alternative is another proxy (Traefik, nginx) with a wildcard certificate. The proxy must keep the `Host` header, pass WebSocket upgrades, and set `X-Forwarded-For`. Perry sets the `Secure` cookie flag from the scheme of `base_url`.

### Secrets

| File in `.generated` | Content | Note |
|---|---|---|
| `perry-secrets.key` | 32-byte key that encrypts workspace secrets in the database. | If you lose it, Perry cannot read the stored secrets. Back it up apart from the database. |
| `oidc-client-secret` | The OIDC client secret of Perry. Authelia holds only its hash. | Change both together. |
| `authelia/configuration.yml` | Session, storage and OIDC secrets of Authelia, and the signing key. | Keep it private (mode 0600). |
| `authelia/users_database.yml` | Users and password hashes. | Make a hash with `authelia crypto hash generate argon2`. |
| `tls/ca.key` | Key of the local CA. | For tests only. Delete it, or keep it private. |

Use real secret management if you have it. Do not commit these files.

### Authelia settings to tighten

- Set `authorization_policy: 'two_factor'` for the Perry client, and set up a notifier (SMTP) and a second factor. The sample uses `one_factor` and a file notifier so that a script can sign in.
- Remove `consent_mode: 'implicit'` if you want a consent screen. The scripted login needs `implicit`.
- Add users to the file. Put the admins in the group `perry-admins` (`admin_group` in the server config).
- Rate-limit `/api/v1/auth/login` in front of Perry. Caddy needs a rate limit module for this. Perry has no rate limit.

### Docker socket

The server container mounts `/var/run/docker.sock`. Any process that can use this socket controls the Docker host. The server needs it to create workspace containers. Workspace containers are privileged (Docker in Docker). Use a dedicated host for Perry, or use Sysbox later (design section 8.4). On a Linux host with a non-root image, add the Docker group to `group_add`. `PERRY_DOCKER_SOCKET` sets another socket path.

### Run one server

Run one `perry-server`. Sign-in state, proxy sessions and desktop codes are in memory. A restart of the server ends the sign-ins in progress and the proxy sessions. Workspace containers and their sessions continue to run.

### Backups

State is in these places:

- Volume `<project>_perry-data`: `perry.db` (the SQLite database).
- Volume `<project>_authelia-data`: the Authelia database (sessions, 2FA devices).
- Workspace volumes `perry-ws-<id>-data` (repositories, sessions) and `perry-ws-<id>-docker` (inner Docker state).
- The files in `.generated` (keys, config, users).

A copy of a running SQLite file can be wrong. Stop the server first:

```sh
docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env stop perry-server
docker run --rm -v perry_perry-data:/data:ro -v "$PWD:/backup" debian:bookworm-slim \
  tar czf /backup/perry-data.tgz -C /data .
docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env start perry-server
```

Use the same method for the workspace data volumes (`perry-ws-<id>-data`). Stop the workspace first. The inner Docker volume is a cache. You can usually skip it.

### Upgrade

1. Get the new images: pull them (release), or build them (checkout: `docker compose -f deploy/compose.yaml -f deploy/compose.build.yaml … build`, and build the workspace image).
2. Run `docker compose … up -d`. The server starts the workspace containers of workspaces that were running.
3. A stopped workspace container uses the new image at its next start. The server compares the image ID of the container with the image ID of `docker.workspace_image`. A running workspace container keeps its old image until it stops. Every `docker.image_check_interval_secs` (default 300) the server checks the running workspace containers. It creates an idle container again with the new image. A container with a working session or a watched terminal keeps running, and the workspace settings show "Container image is out of date". An admin can also call `POST /api/v1/workspaces/{id}/recreate` to replace the container at once. The volumes stay.

## 4a. Executors (other machines)

The server container opens a private listener for executors (`PERRY_EXECUTOR_LISTEN`, default `0.0.0.0:7443` in `compose.yaml`). It serves only `/executor/connect`, in plain HTTP. The compose file publishes it on `${PERRY_EXECUTOR_BIND_ADDR:-127.0.0.1}:${PERRY_EXECUTOR_PORT:-7443}`. Set `PERRY_EXECUTOR_BIND_ADDR` to a LAN or Tailscale address to let other machines use it. Set `PERRY_EXECUTOR_LISTEN=` (empty) to turn it off.

The public URL works for executors too. Caddy needs no extra rule, because Authelia is only the OIDC provider here. Use `--ca-cert deploy/.generated/tls/ca.crt` at `perry-executor enroll` with the local CA. With an existing reverse proxy and a public certificate (section 1d), use no `--ca-cert`. The proxy must not have a forward-auth gate for `/executor/connect` and `POST /api/v1/executors/enroll`.

`deploy/executor.sh linux` starts the Linux executor in the profile `executors`. It pulls the release executor image. When `PERRY_EXECUTOR_IMAGE` is a `:dev` image, it builds the image from the checkout. The guide `docs/executors.md` has the full install steps and the security notes.

## 5. Known limits

- The proxy does not start a stopped workspace.
- Dev servers that check the `Host` header (for example Vite `allowedHosts`) need the public proxy host name.
- The stack was tested on Docker Desktop and OrbStack for macOS (arm64). The external modes (section 1d) were tested on OrbStack with a separate Authelia and Caddy (see the log of WI-123). The shell tests of `setup.sh` and of the modes run without Docker. A native Linux host with amd64 was not tested by a person yet: section 1d and 1e are the commands for it.
- The file `compose.yaml` needs Compose 2.20.3 or newer (`include`). The checks of `setup.sh` print the version that they find.
- `deploy/lan.sh` works only in the bundled mode.
