# Develop Perry with Perry

This guide tells how to set up a Perry server to develop Perry itself, and how an agent does the work loop there. It is for a person and for the agent. See `docs/design-v8.md` for the design.

## 1. Setup

### 1.1 The server

Use any install mode: the Compose stack (`deploy/README.md`) or one container (`docs/install-manual.md`). You must be an instance admin (the admin group of the OIDC provider, exact spelling) to see Settings > Instance.

### 1.2 The workspace

1. Make a workspace, for example "Perry dev". Give it enough resources for a Rust build (6 CPUs and 12 GB of memory work).
2. Add the project `https://github.com/ssttevee/perry-agent.git`, branch `main`.
3. Give the workspace access to GitHub. Do one of these:
   - Add an SSH key (`docs/design-v11.md` section 3) and add its public key to GitHub. An instance or workspace key works in all sessions. A key under Settings > Account works only in the private sessions of that user. Then add a dotfile `.gitconfig` (section 4 of the same design) that sends pushes over SSH:

     ```ini
     [url "git@github.com:"]
         pushInsteadOf = https://github.com/
     ```

     Use `pushInsteadOf`, not `insteadOf`: the runner fetches the project itself, and those fetches do not use the SSH agent.
   - Open a terminal tab and run `gh auth login`. The login stays in `/ws/.config/gh`.
   - Add the secret `git.github.com` (Settings > workspace > Secrets) with a token.

   To sign commits with the same SSH key, add this to the dotfile. Add the public key to GitHub a second time, as a "Signing Key". A key with a passphrase cannot sign until an ssh call has unlocked it (WI-171).

   ```ini
   [gpg]
       format = ssh
   [user]
       signingkey = key::ssh-ed25519 AAAA...
   [commit]
       gpgsign = true
   ```

   Rules that are only for your setup (host names for a privacy check, how to split work into sessions) can go in a workspace `AGENTS.md` (Settings > workspace > Config files). Pi reads it in each session, and it is not in the repository.
4. Add a model key: Settings > workspace > Secrets, kind "API key (provider.<name>)", for example `provider.anthropic`. A built-in provider (for example `openai` or `anthropic`) needs only this key. Pi has its models and their metadata, so you add no model and no provider entry. A subscription login with pi in a terminal tab also works.
5. To use a custom model endpoint (for example a local OpenAI-compatible server), add a model provider: Settings > workspace > Model providers > "Add a provider".
   - The models of a new provider come from the endpoint ("Discover from the endpoint", the default). Perry asks `GET <base URL>/models` each time a session starts, and a pi model picker refresh asks it again (at most once in five minutes). You do not list or track the models. "List by hand" writes each model into `models.json`, as before.
   - Enter an id (for example `llm`), the base URL (for example `http://llm.example.org/v1`) and the API type (usually "OpenAI Chat Completions").
   - Choose the key. "The server needs a key": type the key. Perry stores it as the secret `provider.<id>`, and it never shows it again. "No key needed": Perry writes the placeholder `"apiKey": "none"` into the provider in `models.json`. Pi 1.7 shows the models of a provider only when the provider has a key, so an endpoint with no key still needs the placeholder.
   - A provider with no key at all (for example one that you wrote in the raw editor) shows a warning in the list with the button "Use no key". The button adds the placeholder. A secret has priority over the placeholder. An `apiKey` that you wrote yourself stays as it is.
   - A discovery provider fills the context window, the output limit and the capabilities from the answer of the endpoint (OpenRouter, vLLM, llama.cpp server and LM Studio forms; see `docs/design.md` section 10). The fields that the endpoint does not give come from the pi catalog, when the id (or the id without a suffix such as `-high`) is a known model, and then from the defaults of the provider on the page. A row in "Model overrides" changes one model. "Include ids" and "Exclude ids" filter the ids, and the default leaves out embedding, tts, whisper, dall-e, moderation, image, realtime, audio and transcribe ids, and ids that the pi catalog lists only as image models. An id in "Include ids" (without `*`) stays. If the endpoint does not answer, Perry uses the last list that it got, or shows no models and a warning in the session.
   - Press "List models" to pick the model ids from the endpoint (for a discovery provider: to see which ids the filters keep, and to add overrides). The workspace container asks the endpoint, so a host that only the container can reach works. If the list fails, type the model ids. The list call sends your typed key only when you turn on "Send the key I typed".
   - Save. New sessions can use the models at once. An open session that is idle restarts its pi before the next prompt, so it sees a new key. A session that works now uses the change at the next prompt after its turn.
   - The page changes only the providers that you edit. The rest of `models.json` stays. Settings > workspace > Config files still has the raw editor. The providers of the Instance `models.json` apply to all workspaces. A provider in a workspace `models.json` with the same id replaces the Instance provider in that workspace. An admin sees the Instance providers on the workspace page, in the block "From the Instance".

6. Set the environment of the workspace for the Rust tools. The dev workspace image has the tools, but it sets no variable (design v9 section 11). Add these environment settings to the workspace (`PUT /workspaces/{ws}/env`, or the page Settings > workspace > Environment when it exists), or to the instance when all workspaces need them:

   | Name | Value |
   |---|---|
   | `CARGO_HOME` | `${PERRY_CACHE_DIR}/cargo` |
   | `SCCACHE_DIR` | `${PERRY_CACHE_DIR}/sccache` |
   | `SCCACHE_CACHE_SIZE` | `20G` |
   | `RUSTC_WRAPPER` | `sccache` |
   | `CARGO_INCREMENTAL` | `0` |

   - `${PERRY_CACHE_DIR}` is `/ws/cache` in the workspace container, so the caches stay after a recreate. On an executor it is the cache folder of the workspace on that machine, so the same settings work there too. A machine that has no `sccache` can override a value in the `[env]` table of its `config.toml` (for example `RUSTC_WRAPPER = ''`).
   - Perry itself sets only `XDG_CACHE_HOME=${PERRY_CACHE_DIR}/xdg` at the instance level.
   - A change marks the idle pi processes stale. The next prompt starts a new process with the new values. Open terminals keep their old environment.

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
5. To try a server change on the running server, build dev images and update to them. There are two paths.
   - **Load path (no registry).** The images stay in the Docker of the workspace container, and Perry copies them into the Docker of the host:
     1. Build: `scripts/dev/images.sh` (without `--push`). The script prints the image names and the next step at the end. Each image gets the tag `dev-<sha>` (with `-dirty` for a tree that has changes).
     2. Call the tool `perry_load_images` with the names that the script printed, for example `["perry-server:dev-1a2b3c4", "perry-workspace:dev-1a2b3c4", "perry-executor:dev-1a2b3c4", "perry-workspace-dev:dev-1a2b3c4"]`. Include `perry-workspace-dev` when a workspace uses it as its image override. Use the tag of the build, not `dev-latest`. The load takes some minutes for several GB.
     3. Call the tool `perry_update` with the full server image name, for example `perry-server:dev-1a2b3c4`. Give the tag in the name: a value with no `:` and no `/` is read as a tag of a registry.
     4. Only an instance admin can load images. The same rule is true for `perry_update`.
   - **Registry path.** Build and push with `scripts/dev/images.sh --push`, then call `perry_update` with the tag (for example `dev-1a2b3c4`). The dev registry must be on (`docs/design-v8.md` section 5).
   - For a release image that you built on another machine, use `docker save` and `docker load` on the host. See `docs/install-manual.md` section 8.
   - The server restarts. Your session gets a continue prompt after the restart. Read the result of the update in that prompt.
   - Images that an executor built (with `run_on`) are in the Docker of that executor. The load path does not copy them. Build the images in the workspace container.
6. Write the log of the work item (`## Log`, `## Follow-ups`) and set its status.

## 3. Rules that are easy to forget

- Write all prose in ASD-STE100 Simplified Technical English.
- Do not commit personal URLs, host names, IP addresses, home paths or IDs of a real setup. Use `perry.example.org` and `192.0.2.10`.
- Database migrations must work with the old server for one version (`AGENTS.md`, "Database migrations"), because an update can roll back.
- A test that cannot work on one OS gets `#[cfg]` with a reason. Do not skip a test only because it is flaky.
