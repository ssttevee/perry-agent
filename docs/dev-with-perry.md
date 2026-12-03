# Develop Perry with Perry

This guide tells how to set up a Perry server to develop Perry itself, and how an agent does the work loop there. It is for a person and for the agent. See `docs/design-v8.md` for the design.

## 1. Setup

### 1.1 The server

Use any install mode: the Compose stack (`deploy/README.md`) or one container (`docs/install-manual.md`). You must be an instance admin (the admin group of the OIDC provider, exact spelling) to see Settings > Instance.

### 1.2 The workspace

1. Make a workspace, for example "Perry dev". Give it enough resources for a Rust build (6 CPUs and 12 GB of memory work).
2. Add the project `https://github.com/ssttevee/perry-agent.git`, branch `main`.
3. Give the workspace access to GitHub. Do one of these:
   - Open a terminal tab and run `gh auth login`. The login stays in `/ws/.config/gh`.
   - Add the secret `git.github.com` (Settings > workspace > Secrets) with a token.
4. Add a model key: Settings > workspace > Secrets, kind "API key (provider.<name>)", for example `provider.anthropic`. A subscription login with pi in a terminal tab also works.

The default workspace image has no Rust toolchains. You can use the dev workspace image (`perry-workspace-dev`, see `deploy/README.md`) as the image override of the workspace. Or you can run all builds on executors (section 1.3).

### 1.3 The executors

`scripts/check-all.sh` must pass on Linux, macOS and Windows (`AGENTS.md`). Add one executor for each OS that the workspace container does not cover:

1. Settings > Instance > Executors > Add executor. Run the command on the machine.
2. Install the dev tools and run `perry-executor doctor --dev` (`docs/executors.md`, "Executors for Perry development"). Install mise first: `mise install` in a checkout gets Zig, Node, shellcheck and actionlint from `mise.toml`. On Linux, then run `scripts/dev/linux-deps.sh --install` for the C libraries.
3. The executor sets the label `os` (`linux`, `macos` or `windows`). `run_on` selects the machine by this label.

Run `scripts/check-all.sh` once on each executor by hand. The first build is slow. The next runs use the cache in `PERRY_CACHE_DIR`.

## 2. The loop (for the agent)

1. Read `AGENTS.md`, `docs/design.md`, the newest `docs/design-v*.md` and the index `docs/work/README.md`. Read your work item.
2. Make the change in a worktree session. Commit often, with the format of `AGENTS.md`.
3. Run the checks:
   - Linux: `scripts/check-all.sh` in the workspace container if it has the toolchains, else `run_on` with `os=linux`.
   - macOS and Windows: `run_on` with `os=macos` and `os=windows`, command `scripts/check-all.sh`, `timeout_s` 7200.
   - Read the summary at the end of each result. Fix real failures.
4. Ask the user before you push or merge to `main`.
5. To try a server change on the running server, build dev images and update to them:
   - Build: `scripts/release/images.sh --image server --image workspace --version <x.y.z-dev.n>` (add `--platform linux/amd64` for an amd64 server).
   - Copy them to the server host with `docker save` and `docker load`, or push them to a registry.
   - Update with the `perry_update` tool or Settings > Instance > Updates. Give the full server image name for a local image, or a tag for a registry. See `docs/install-manual.md` section 8.
   - The server restarts. Your session gets a continue prompt after the restart. Read the result of the update in that prompt.
6. Write the log of the work item (`## Log`, `## Follow-ups`) and set its status.

## 3. Rules that are easy to forget

- Write all prose in ASD-STE100 Simplified Technical English.
- Do not commit personal URLs, host names, IP addresses, home paths or IDs of a real setup. Use `perry.example.org` and `192.0.2.10`.
- Database migrations must work with the old server for one version (`AGENTS.md`, "Database migrations"), because an update can roll back.
- A test that cannot work on one OS gets `#[cfg]` with a reason. Do not skip a test only because it is flaky.
