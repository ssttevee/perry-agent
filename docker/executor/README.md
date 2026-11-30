# Perry Linux executor image

This image runs `perry-executor` in a container. Build it from the repository root:

```sh
docker build -f docker/executor/Dockerfile -t perry-executor:dev .
```

The image has git, `build-essential`, curl and CA certificates. It has no Node, no pi and no model key.

## Run

The entrypoint enrolls once when `PERRY_EXECUTOR_TOKEN` is set and the volume has no key. Then it runs the executor.

| Variable | Meaning |
|---|---|
| `PERRY_EXECUTOR_URL` | The server URL. Needed for the first start. |
| `PERRY_EXECUTOR_TOKEN` | The one-time enrollment token. Needed for the first start. |
| `PERRY_EXECUTOR_NAME` | The name of the runner (optional). |
| `PERRY_EXECUTOR_CONNECT_URL` | A second server URL for `run`, for example `http://perry-server:7443` (the private listener). The entrypoint writes it to `config.toml` at each start (optional). |
| `PERRY_EXECUTOR_CA_CERT` | A PEM file with an extra CA to trust (optional). Mount the file in the container. |

The volume `/data` holds the key, `config.toml` and the checkouts. Keep it between restarts. Without the volume, the executor enrolls again and the server gets a second runner.

```sh
docker run -d --name executor-linux -v executor-data:/data \
  -e PERRY_EXECUTOR_URL=https://perry.example -e PERRY_EXECUTOR_TOKEN=<token> \
  perry-executor:dev
```

`docker run ... perry-executor:dev prune --dry-run` shows old checkouts. `prune` needs the executor to be stopped.
