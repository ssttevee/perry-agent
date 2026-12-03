# WI-117: Bootstrap the Perry dev workspace and the first full loop

- Status: in-progress
- Wave: 36
- Depends on: 111, 112, 113, 114, 115, 116
- Path: the live stack, `docs/dev-with-perry.md`
- Branch:

## Goal

See `docs/design-v8.md` section 2. The orchestrator and the user set up the "Perry dev" workspace on the live stack and run the full loop once: change, checks on three OSes, images, update, continue.

## Scope

- Turn on the dev profile on the live stack. Build and push the first dev images by hand.
- Make the workspace "Perry dev" with `perry-workspace-dev` and the limits. Add the Perry repository (GitHub access through a workspace secret).
- Label the executors `os=macos` and `os=windows`. Set them up for development (`doctor --dev`).
- Run a small real change through the loop. Record the times of each step.
- Write `docs/dev-with-perry.md`: the setup and the loop, for a person and for the agent.

## Acceptance criteria

- One full loop without a manual step between `perry_update` and the result prompt.
- One rollback check with a bad build.

## Log

## Follow-ups

### 2026-12-01, setup (orchestrator)

- The workspace "Perry dev" exists on the live stack. Image override `localhost:5050/perry-workspace-dev:dev-good2`, 6 CPUs, 12 GB. Projects: `perry-agent` (`main`) and `fabrum` (`trunk`), cloned from GitHub. Zig 0.17.0 and cargo 1.100.1 are in the container.
- The override applies only when the container is made again. The first container used the default image, so I used `POST /workspaces/{ws}/recreate`.
- The Mac executor runs as the launchd agent `gg.perry.executor`. The program is `~/.local/bin/perry-executor` (release build of `main`). The config and the key moved from the test directory to `~/.config/perry-executor`, so the executor id stays the same. `doctor --dev` passes in the service environment.
- I had to set the `PATH` of the plist by hand, because Zig is only on the `PATH` of `~/.zshrc`. WI-121 fixes this.
- The executor reports the labels `os`, `arch`, `docker` and `hostname`. No labels by hand are necessary.
- An old executor entry "mac" (version 0.1.0, offline) is in the list. Revoke it.
- GitHub access: WI-120 adds `gh` to the workspace image, with the sign-in on `/ws`.

### 2026-12-01, update to dev-897f05a (WI-120 and WI-121)

- Images built in the Demo workspace container with `scripts/dev/images.sh --push --tag dev-897f05a`: 12.6 minutes (warm cache, but the base image changed).
- `POST /api/v1/admin/update {"tag":"dev-897f05a"}`: `done` in 24 s. The server and the Linux executor run `dev-897f05a`, build `0.0.1+897f05a8866c`.
- "Perry dev" did not move: the update did not pull the new override image. I pulled it by hand and used recreate. Now `gh` 2.106.0 is in the container, `GH_CONFIG_DIR=/ws/.config/gh`, and git uses `gh` for github.com.
- "Demo" stays on `dev-good2`. The server calls it busy, but it has no running session. See WI-122.

### 2026-12-02, a second server (orchestrator)

- A second server runs in one container (WI-124) on a separate Linux host, with an existing OIDC provider and reverse proxy. It runs dev images that were copied with `docker save` and `docker load` (WI-127).
- A Linux machine is an executor with the dev tools (rustup with `stable` and `1.100.0`, Zig 0.17, Node 22). `doctor --dev` passes. It runs as a systemd user service with linger.
- The first sign-in did not give the admin role: the group name in the provider had a typo. The group name must match `PERRY_AUTH_ADMIN_GROUP` exactly.
- `docs/dev-with-perry.md` is written: the setup and the loop, for a person and for the agent.
