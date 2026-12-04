# Perry concepts and requirements

This page names the parts of Perry and lists what each part needs. The other guides use the same names.

## Names

| Name | What it is | Where it runs |
|---|---|---|
| Server | `perry-server`. It has the API, the web client, the sign-in and the database. | One host with Docker. |
| Workspace | A group of projects and sessions, with its members. | In the server database. |
| Workspace container | One container for each workspace (`perry-ws-<id>`, image `perry-workspace`). It runs pi, the git worktrees and the terminals. The server makes it. | On the server host. |
| Executor | The program `perry-executor` on another machine. It runs commands and terminals for agents (`run_on`). The whole instance shares it. | On Linux, macOS or Windows, on a host or in a container. |
| Client | The desktop app, the web client (also as a PWA) or the hosted client. | On any device. |

Use these words in the same way each time:

- "Workspace container" is the container of a workspace. The server makes it and removes it.
- "Executor" is a machine that you enroll. The program on it is `perry-executor`. The Settings page calls the list "Executors".
- Do not use "runner" alone. The program `perry-runner` is the part that runs in the workspace container. Its name is internal.

## Picture

```
 Client (desktop app, browser, PWA)
        |  HTTPS, WebSocket
        v
 +-------------------- server host (Docker) ---------------------+
 |  Caddy --> perry-server --> Authelia (sign-in)                 |
 |                |  Docker socket                                |
 |                v                                               |
 |   workspace container A          workspace container B         |
 |   (pi, git worktrees, terminals, Docker inside)                |
 +------------------------^---------------------------------------+
                          | outbound WebSocket (the executor connects out)
          +---------------+----------------+
          v                                v
   Executor on a Mac       Executor on Windows or Linux
```

The agent (pi) always runs in a workspace container. An executor only runs commands for the agent.

## The development image and the resource limits

The image `perry-workspace-dev` is the workspace image plus the tools that build and test Perry: Rust (the pinned `stable` and the `ui/` toolchain), Zig, the Linux packages of the UI, `actionlint`, `shellcheck`, `cargo-zigbuild` and `sccache`. The release does not publish it. Build it with the commands in `docker/workspace-dev/README.md`.

An instance admin chooses the image of a workspace in Settings > Workspace > General ("Image"). Empty means the image of the instance (`[docker] workspace_image`). The cache folder `PERRY_CACHE_DIR=/ws/cache` is on the data volume, so it stays after a recreate. The tool caches (for example `CARGO_HOME`) are environment settings that point into it (`docs/design.md` section 10).

A cargo build can use all CPUs and memory of the host. Set a limit to protect the server:

- `[docker] cpus` (for example `3.5`) and `[docker] memory` (for example `"12g"`) limit all workspace containers. The default is no limit.
- An instance admin can set `CPU limit` and `Memory limit` for one workspace in Settings > Workspace > General. This value wins over the instance value. An empty value clears it.
- Memory uses binary units: `512m` is 512 MiB and `12g` is 12 GiB.
- A change takes effect when the workspace container is created again ("Recreate container"). A running container keeps its old limits.

## Requirements

| Part | Needs |
|---|---|
| Server host | Docker Engine 24 or newer with Compose v2. 2 CPUs, 4 GB RAM and 20 GB disk. Access to the Docker socket. Permission to run privileged containers, because the workspace container runs Docker inside. An OIDC provider (the stack includes Authelia). `openssl` and `curl` for `deploy/setup.sh`. |
| Workspace container | Nothing more. The server pulls the image `perry-workspace` when it is missing. |
| Executor | git 2.30 or newer. A shell (bash, zsh, PowerShell or cmd). Outbound HTTPS to the server. The server CA file, if the CA is private. No Node, no pi and no model key. |
| Client | A browser with WebAssembly, or the desktop app. |

## Where to go next

- Start the server: [deploy/README.md](../deploy/README.md), section "First run".
- Add an executor: [executors.md](executors.md).
- Design: [design.md](design.md) and the later design files.
