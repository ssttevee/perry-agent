# Perry concepts and requirements

This page names the parts of Perry and lists what each part needs. The other guides use the same names.

## Names

| Name | What it is | Where it runs |
|---|---|---|
| Server | `perry-server`. It has the API, the web client, the sign-in and the database. | One host with Docker. |
| Workspace | A group of projects and sessions, with its members. | In the server database. |
| Home runner | One container for each workspace (`perry-ws-<id>`, image `perry-runner`). It runs pi, the git worktrees and the terminals. The server makes it. | On the server host. |
| Runner (executor) | The program `perry-executor` on another machine. It runs commands and terminals for agents (`run_on`). The whole instance shares it. | On Linux, macOS or Windows, on a host or in a container. |
| Client | The desktop app, the web client (also as a PWA) or the hosted client. | On any device. |

Use these words in the same way each time:

- "Home runner" is the container of a workspace. The server makes it and removes it.
- "Runner" is a machine that you enroll. The program on it is the executor. The Settings page calls it "Runners".
- "Executor" is the program `perry-executor`. Use it when you talk about the file, the install or the config.

## Picture

```
 Client (desktop app, browser, PWA)
        |  HTTPS, WebSocket
        v
 +-------------------- server host (Docker) ---------------------+
 |  Caddy --> perry-server --> Authelia (sign-in)                 |
 |                |  Docker socket                                |
 |                v                                               |
 |   home runner of workspace A   home runner of workspace B     |
 |   (pi, git worktrees, terminals, Docker inside)                |
 +------------------------^---------------------------------------+
                          | outbound WebSocket (the executor connects out)
          +---------------+----------------+
          v                                v
   Runner (executor) on a Mac       Runner (executor) on Windows or Linux
```

The agent (pi) always runs in a home runner. A runner only runs commands for the agent.

## Requirements

| Part | Needs |
|---|---|
| Server host | Docker Engine 24 or newer with Compose v2. 2 CPUs, 4 GB RAM and 20 GB disk. Access to the Docker socket. Permission to run privileged containers, because the home runner runs Docker inside. An OIDC provider (the stack includes Authelia). `openssl` and `curl` for `deploy/setup.sh`. |
| Home runner | Nothing more. The server pulls the image `perry-runner` when it is missing. |
| Runner (executor) | git 2.30 or newer. A shell (bash, zsh, PowerShell or cmd). Outbound HTTPS to the server. The server CA file, if the CA is private. No Node, no pi and no model key. |
| Client | A browser with WebAssembly, or the desktop app. |

## Where to go next

- Start the server: [deploy/README.md](../deploy/README.md), section "First run".
- Add a runner: [executors.md](executors.md).
- Design: [design.md](design.md) and the later design files.
