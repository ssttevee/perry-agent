# Manual install: one container

This guide is for advanced users. You already have an OIDC provider (for example Authelia) and a reverse proxy that ends TLS. You start the Perry server with one `docker run`. You need no Compose file, no config file, no setup script and no `docker network create`.

For the easy path (a Compose stack with the sample users and a local CA), use [deploy/README.md](../deploy/README.md).

## 1. What you need

- Docker Engine 24 or newer. The host needs 2 CPUs, 4 GB RAM and 20 GB of free disk.
- Permission to run privileged containers. The workspace container runs Docker inside.
- An OIDC provider that you can reach from the Perry host with its public name.
- A reverse proxy that ends TLS for the public host name of Perry (section 4).

## 2. The minimum command

```sh
docker run -d --name perry-server --restart unless-stopped \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v perry-data:/data \
  -p 8080:8080 \
  -e PERRY_BASE_URL=https://perry.example.org \
  -e PERRY_AUTH_ISSUER=https://auth.example.org \
  -e PERRY_AUTH_CLIENT_SECRET='change-me' \
  -e PERRY_AUTH_ADMIN_GROUP=perry-admins \
  ghcr.io/ssttevee/perry-server:0.1.0
```

Change the client secret and the version (the example values are `change-me` and `0.1.0`).

What the server does at the first start:

1. It makes the secrets key `/data/secrets.key` (random, mode 0600). **Back up this file apart from the database** (section 6).
2. It makes the Docker network `perry-net`, and it connects its own container to this network. The server reaches the workspace containers by name on this network (`perry-ws-<id>:7070`).
3. It makes the database `/data/perry.db`.
4. It reads the OIDC metadata from the issuer. The server does not start if the provider does not answer.

The workspace image is `ghcr.io/ssttevee/perry-workspace:<version>`, the same version as the server. The server pulls it when the first workspace starts. Set `PERRY_WORKSPACE_IMAGE` to use another image.

The Docker socket gives full control of the Docker host to the server container. Use a dedicated host. See the notes in [deploy/README.md](../deploy/README.md), section 4.

## 3. The OIDC client

Add a client to your provider. The values:

- Client id: `perry`. Set `PERRY_AUTH_CLIENT_ID` for another id.
- Redirect URI: `https://perry.example.org/api/v1/auth/callback` (the value of `PERRY_BASE_URL` and the path).
- Scopes: `openid profile email groups`.
- Client type: confidential, PKCE `S256`, grant `authorization_code`, token endpoint method `client_secret_basic`.
- The ID token (or the userinfo answer) must have the claim `groups`, if you use `PERRY_AUTH_ADMIN_GROUP`.

Make the group of the admins (for example `perry-admins`) in the provider. A member of the group is an instance admin.

The complete Authelia client block is in [docs/authelia.md](authelia.md). If the provider has a certificate from a private CA, mount the CA file and set `PERRY_AUTH_CA_FILE`.

## 4. The reverse proxy

The server listens on plain HTTP on port 8080. Your proxy must:

- Send the requests for the public host name to port 8080 of the server.
- Keep the `Host` header. The server checks the origin of requests with it.
- Set `X-Forwarded-For`, `X-Forwarded-Proto` and `X-Forwarded-Host`.
- Allow WebSocket upgrades (the client and the terminals use them).
- Not use forward-auth in front of Perry. Perry does its own sign-in. See [deploy/README.md](../deploy/README.md), section 1d, for the paths that must stay open.

A Caddy example:

```
perry.example.org {
	reverse_proxy 192.0.2.10:8080
}
```

When the proxy runs in a container, you can put it on the network `perry-net` and use `perry-server:8080`. Then you do not need to publish the port. Publish the port on a trusted address only (`-p 192.0.2.10:8080:8080`).

## 5. Environment variables

An empty value counts as not set. A variable replaces the same value of a config file.

| Variable | Default | Use |
|---|---|---|
| `PERRY_BASE_URL` | none (needed) | The public URL, for example `https://perry.example.org`. |
| `PERRY_LISTEN` | `0.0.0.0:8080` | The address of the HTTP listener in the container. |
| `PERRY_DATA_DIR` | `/data` (no config file) | The directory of `perry.db` and `secrets.key`. |
| `PERRY_SECRETS_KEY_FILE` | `<data dir>/secrets.key` | A key file that you made. It must exist. |
| `PERRY_AUTH_ISSUER` | none (needed) | The issuer URL of the OIDC provider. |
| `PERRY_AUTH_IDENTITY_ISSUER` | the issuer of the ID token | The issuer value in the user key. Use it only when the provider has two names. |
| `PERRY_AUTH_CLIENT_ID` | `perry` | The OIDC client id. |
| `PERRY_AUTH_CLIENT_SECRET` | none | The OIDC client secret. |
| `PERRY_AUTH_CLIENT_SECRET_FILE` | none | A file with the client secret. Use this or the variable above, not both. |
| `PERRY_AUTH_ADMIN_GROUP` | none | The OIDC group of the instance admins. |
| `PERRY_AUTH_CA_FILE` | none | A PEM file with extra CA certificates for the OIDC provider. |
| `PERRY_AUTH_SCOPES` | `profile,email,groups` | Scopes in addition to `openid`, separated by commas. |
| `PERRY_WORKSPACE_IMAGE` | `ghcr.io/ssttevee/perry-workspace:<version>` | The workspace image. `PERRY_RUNNER_IMAGE` is the old name. |
| `PERRY_NETWORK` | `perry-net` | The Docker network of the server and the workspace containers. |
| `PERRY_DOCKER_WORKSPACE_DATA_DIR` | none (Docker volumes) | A folder of the Docker host for the data of the workspaces (section 6.1). |
| `PERRY_API_MAX_IMPORT_BYTES` | `268435456` (256 MiB) | The largest session import bundle, in bytes. It must not be 0. Same as `api.max_import_bytes` (section 7). |
| `PERRY_APPS_DOMAIN` | none (proxy off) | The base domain of the workspace port proxy (section 7). |
| `PERRY_WEB_DIR` | `/usr/share/perry/web` | The web client files. An empty value runs a headless server. |
| `PERRY_EXECUTOR_LISTEN` | none | A second plain listener for executors, for example `0.0.0.0:7443` (section 7). |
| `PERRY_EXECUTOR_CA_URL`, `PERRY_EXECUTOR_CA_FILE` | none | A URL or a file with the CA certificate for the enrollment commands of executors. |
| `PERRY_DEV_REGISTRY` | none | The `host:port` of a dev registry. The server gives it to the workspace containers (section 7). |
| `PERRY_CONFIG` | none | The path of an optional TOML config file (the option `--config`). |
| `RUST_LOG` | `info` | The log level. |

All other settings (timeouts, limits, the scheduler) need a config file. Mount a file at `/etc/perry/perry-server.toml`. The server reads it when it exists. The keys are in [docs/perry-server.example.toml](perry-server.example.toml). The variables above replace the values of the file.

The server never writes the values of secrets to its log. Pass the client secret as a file (`-v ./secret:/run/secrets/oidc:ro -e PERRY_AUTH_CLIENT_SECRET_FILE=/run/secrets/oidc`) if you do not want it in the output of `docker inspect`.

## 6. Volumes and backups

| Volume | Content | Back up? |
|---|---|---|
| `perry-data` (`/data`) | `perry.db` and `secrets.key` | Yes. Keep a copy of `secrets.key` in a place apart from the database. |
| `perry-ws-<id>-data` | The files of one workspace (repositories, sessions) | Yes. |
| `perry-ws-<id>-docker` | The inner Docker state of one workspace | Usually no. It is a cache. |

The database holds the secrets of users, encrypted with `secrets.key`. Without the key, these secrets are lost. The server refuses to make a new key when the database has encrypted secrets and the key file is missing. Restore the original key file.

A copy of a running SQLite file can be wrong. Stop the server first:

```sh
docker stop perry-server
docker run --rm -v perry-data:/data:ro -v "$PWD:/backup" debian:bookworm-slim \
  tar czf /backup/perry-data.tgz -C /data .
docker start perry-server
```

Stop a workspace before you copy its data volume.

### 6.1 Workspace data on a host folder

All Docker data of a host can be in one small disk image (for example Docker Desktop). Then the workspaces run out of space. The setting `[docker] workspace_data_dir` (variable `PERRY_DOCKER_WORKSPACE_DATA_DIR`) puts the data of each workspace (`/ws`) in a folder of the host. The default is empty: Docker volumes.

```sh
-e PERRY_DOCKER_WORKSPACE_DATA_DIR=/srv/perry/workspaces
```

- The path is a path of the Docker host. It must be absolute. It must not contain `..`, a colon or a comma.
- Make the folder on the host before you start the server. Do not mount it into the server container. The server makes the folder of a workspace with a short helper container that uses the workspace image.
- A workspace uses the folder `<dir>/<workspace id>`. A workspace that Perry made stays there. Perry never deletes a folder, also when you remove the workspace. Delete it by hand.
- Use a local file system on a fast disk (for example a path on an SSD of the host). A workspace runs git, builds and caches with many small files.
- Do not use a FUSE or union mount, or a network share. They are slow for many small files, and hard links, file watches (inotify) and file locks can fail or act differently there. A share that the host serves as a plain bind mount of one disk is good.
- Do not let other tools move or sync the files while workspaces run (for example a tool that moves files between disks on a schedule).
- The file system must keep owners and modes. The server checks this at start. It makes a folder, sets a mode and an owner, and reads them back. It logs an error if this fails. The server still starts.
- The inner Docker data of a workspace (`perry-ws-<id>-docker`) stays a Docker volume. Overlay storage does not work on all file systems.
- The settings of a workspace show its data place: a volume or a folder.

**An existing workspace moves.** The move happens when the container of the workspace is created again (a new image, the action `recreate`, or an update). The old container is already removed, so nothing writes to the volume. The helper copies the volume to a staging folder. It compares the copy with the volume (the list of files, types, modes, owners, sizes, link targets and the hash of each file). Then it moves the staging folder into place, and the new container uses the folder.

- The old volume `perry-ws-<id>-data` stays. A rollback to an old server finds it, but it has only the data from before the move. Later changes are in the folder only. Copy them back by hand if you roll back.
- If the copy or the check fails, the workspace keeps its volume and keeps running. The server logs the error. The next time the container is created again, the move starts again with a new staging folder.
- Other errors stop the start of the workspace, because the old volume can be out of date. For example: a folder of the workspace exists and Perry did not make it, or the helper cannot run. Read the log, fix the cause and start the workspace again.
- If you remove the setting after a move, the workspace does not go back to the old volume. The old volume says that the data moved, and the start fails with a clear message. Set the same folder again. To go back to a volume, copy the folder into the volume by hand and delete the file `.perry-moved` in the volume.
- Remove the old volumes yourself when you are sure about the move: stop the workspace and run `docker volume rm perry-ws-<id>-data`.

Back up the folders like the volumes.

## 7. Optional parts

### Executors on other machines

Executors connect through the public URL, like every client. For a LAN or a Tailscale address, start the private listener and publish its port on that address only:

```sh
  -e PERRY_EXECUTOR_LISTEN=0.0.0.0:7443 \
  -p 192.0.2.10:7443:7443 \
```

Set `server_url = "http://192.0.2.10:7443"` in the executor config. Never publish this port on an untrusted network. See [docs/executors.md](executors.md).

### The workspace port proxy

Set `PERRY_APPS_DOMAIN=apps.example.org`. You need the DNS name `*.apps.example.org` and a wildcard certificate. The proxy sends `*.apps.example.org` to port 8080 of the server, like the main host. The domain must not be the main host or a parent of it.

### Size limit of a session import

The import route accepts a bundle up to 256 MiB. A thread with its children must fit in one bundle. To import a larger bundle, raise the limit: set `PERRY_API_MAX_IMPORT_BYTES` (a number of bytes) or `max_import_bytes` in the `[api]` section of the config file. The variable replaces the file. The server refuses the value 0. It writes the value to the log at the start when it is not the default. A refused import (413 `too_large`) names the limit and the setting.

A larger limit needs more resources. The server writes the body of each import to a temporary file, so it needs free disk space of the size of the bundle. The workspace container needs the same space in the workspace volume while the import runs. The server does not keep the bundle in memory, but the validation keeps some data for each entry of a session, so memory use grows with the number of entries. Imports of different workspaces can run at the same time. Do not set the limit larger than your free disk space.

A workspace container with an older runner image keeps a limit of 256 MiB for one session file. Recreate the workspace container to use the new limit.

### The dev registry

`PERRY_DEV_REGISTRY=perry-registry:5000` tells the workspace containers about a registry. You must run that registry yourself, on the network `perry-net`, with the alias `perry-registry`. This is only for development.

## 8. Self-update

The server in one container can update itself, with an automatic rollback. The behavior for the user is the same as in the Compose stack: Settings > Instance > Updates, `POST /api/v1/admin/update`, the `perry_update` tool and the move of the workspaces to the new workspace image. See `deploy/README.md`, section 1c.

### How the update works

1. The server gets the new server image and the new workspace image. A tag means `ghcr.io/ssttevee/perry-server:<tag>` and `perry-workspace:<tag>`, and the server pulls them. `PERRY_UPDATE_REGISTRY` changes the registry. A full image name uses the image from the local Docker (see "Update to a local image"). The server refuses an image that has the same image ID as the server that runs now. A failed pull changes nothing.
2. The server writes the update to the database and makes the database copy `perry.db.pre-<id>` in the data volume.
3. The server starts a helper container. It uses the image of the server that runs now (the old image, which works). It has the same volumes as the server, it has the Docker socket, and it joins the workspace network. It runs `perry-server update-container`.
4. The helper copies the settings of the server container (inspect data) to a new container with the new image. It stops the old container, renames it to `<name>-pre-<id>`, creates the new container with the old name, and starts it.
5. The helper waits up to 120 seconds until the new container runs the new image and `/api/v1/version` answers two times.
6. On success the helper writes the result and removes the old container. On a failure it removes the new container, puts back the database copy, renames the old container back, starts it and writes the result `rolled_back`.
7. The server that starts (new, or old after a rollback) reads the result, sets the update to `done` or `rolled_back`, moves the workspaces to the new image and tells the session.

The helper and the files of the update are in `/data/update` (`<id>.log` is the log, `<id>.result` is the result). The log path in the result message is a path inside the container.

### What the new container gets

The new container has the same name, environment, labels, command, user, ports, volumes, restart policy and networks as the old one. A value that the old image gave (for example `PERRY_BUILD_ID` or the health check of the image) is left out, so that the new image gives its own value. `PERRY_WORKSPACE_IMAGE`, `PERRY_RUNNER_IMAGE` and `PERRY_SERVER_IMAGE` get the new image when you set them. Docker does not tell whether you typed a value that is equal to the image default. Such a value counts as a default.

### What the update needs

- The Docker socket in the server container (as for the workspaces).
- The data directory (`/data`) on a volume or a bind mount. The helper sees the same files.
- The server on the workspace network (`PERRY_NETWORK`). The server joins it by itself at start.
- The server must listen on an address that is not the loopback address (the default `0.0.0.0:8080` is right).
- A container without `--rm` and without `--network host`.

If one of these is missing, the update stops before the first change and the row shows the reason.

### If the helper stops in the middle

Each step of the helper is safe to run again. Docker starts the helper again after a failure. When the server runs, it starts the helper again with `--resume` if the helper has no result. A new server that starts does the same, so a stop of the helper does not leave the update open. When no server answers and the helper does not run, remove the new container (if it exists) and start the container `<name>-pre-<id>` (the old server). It finds the open update and resumes it, or rolls it back.

### Update to a local image

You can update to a dev build that is only in the local Docker, with no registry. A tag always pulls the images, because a tag can move. A full image name does not: the server uses the local image and pulls it only when it is missing. If it is missing and the pull fails, the update stops before the first change.

1. On the build machine, save the images of the build. The server image is the one that matters. Save the workspace image too, because the workspaces move to it:

   ```sh
   docker save -o perry-dev.tar example.org/perry-server:dev1 example.org/perry-workspace:dev1
   ```

2. Copy the file to the host of the server and load it there:

   ```sh
   docker load -i perry-dev.tar
   ```

3. In Settings > Instance > Updates, type the full server image name (`example.org/perry-server:dev1`) and click "Update" two times. The `perry_update` tool takes the same value in its `tag` field. The API takes it in `server_image`.

The server finds the workspace image (and the executor image in a Compose stack) with the same name pattern and the same tag: `example.org/perry-workspace:dev1`. These images must be local too, or the server pulls them. Use a new tag for each build. The server refuses an update to an image with the same image ID as the server that runs now.

### Load the images of a workspace (no registry)

An agent in a Perry workspace builds the images in the Docker daemon of its workspace container, and the host cannot see them. Perry can copy them into the Docker of the host. You do not need a registry or a file.

- `POST /api/v1/admin/images/load` with `{"workspace": "<workspace id>", "images": ["perry-server:dev1", "perry-workspace:dev1"]}`. Only an instance admin can call it. The call answers when the copy has ended, with the names and the image IDs of the host.
- The `perry_load_images` tool of the agent makes the same call for the workspace of its session.
- The server runs `docker image save` in the workspace container (a Docker exec) and gives the output to the Docker of the host as a stream. The server needs the Docker socket, as for the workspaces. The workspace container must run and have its own Docker (the default image has).
- The names get tags in the host only after the whole copy has worked. A copy that fails before this step changes no name of the host. Docker can keep the layers that it loaded. If a tag call fails (this is rare), the names that Perry added before it stay, and they point to complete images.
- A load that takes longer than 40 minutes is stopped, and the next load can start.
- Errors: 400 for a bad name (use lowercase `repository:tag`, no digest), 404 for an image that is not in the workspace Docker or an unknown workspace, 409 when another load runs, 503 when the workspace container does not run, 502 with the Docker error for a broken stream or a failed load, 507 when the host has no space.
- Then update with the full name, as in "Update to a local image": for example `perry-server:dev1`. Load the workspace and executor images with the same tag too.
- A server that runs the host Docker in a VM (Docker Desktop) needs space in the VM for the images. Check it before a load of several GB.

### Update by hand

You can still update without the helper:

```sh
docker pull ghcr.io/ssttevee/perry-server:<version>
docker stop perry-server && docker rename perry-server perry-server-old
# run the same docker run command again with the new version
docker rm perry-server-old
```

The volume keeps your data. A server of a new version can migrate the database. Take a backup before.

## 9. What this mode does not have

- The Linux executor container of the stack. Use an executor on another machine (section 7).
- The sample users, the local CA and the phone test of `deploy/lan.sh`.

## 10. Check the result

```sh
docker logs perry-server | head -20
curl -fsS http://127.0.0.1:8080/api/v1/version
docker network inspect perry-net --format '{{range .Containers}}{{.Name}} {{end}}'
```

The network must list `perry-server`. Open `https://perry.example.org` and sign in.

## 11. Problems

- `the public base URL is not set`: set `PERRY_BASE_URL`.
- The server does not start and the log names the OIDC provider: the container cannot reach the issuer. Check DNS and the CA.
- `the secrets key ... is missing, but the database already has encrypted secrets`: you removed `secrets.key`. Restore it.
- The log says `cannot find the id of that container`: the server cannot see its own container (host network mode). Connect the container to the network by hand: `docker network connect perry-net perry-server`.
