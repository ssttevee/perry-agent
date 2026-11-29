# WI-059: Extensions and dynamic options

- Status: in-progress
- Wave: 17
- Depends on: WI-057, WI-058, WI-060
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-layers`, `crates/perry-client-core`, `ui/perry-ui`, `ui/fixture`, `docker/runner`
- Branch: ssttevee/dynamic-extension-options

## Goal

List the pi packages and extensions of a workspace, and show their options as forms: flags from introspection, and settings from the Perry `package.json` convention. See `docs/design-v4.md` section 6 and section D of `docs/research/pi-1.7-parity.md`.

## Scope

- First check in the `perry-runner:dev` image: (1) the SDK path `DefaultResourceLoader({cwd, agentDir})`, `reload()`, `getExtensions()`, with the project trust that Perry forces; (2) an unknown settings key survives the settings load and reaches `pi.getSettings()` (a fixture extension that reads it). Write the results in the log. If (1) fails, ship the packages list and the settings convention, and move flags to the backlog.
- Discovery runs with the same `cwd`, agent dir, layers and trust as a session of the target, with a 20 s time limit and a memory limit. Show its errors on the page.
- An introspection script in the runner image. Runner request `extensions {cwd}` → `extensions_result {extensions: [{path, package, bundled, flags, commands, tools, settings?: {key, schema}}], packages: [{source, installed, version?}]}`. Use the WI-060 short-process helper rules for the cache (60 s, dropped by `sync_config`).
- Flag values from the merged layer key `perryExtensionFlags`. At each pi start with flag values, pass only flags that a loaded extension registers. Use the cache only when it has the current layer generation and `cwd`; else run discovery first. If discovery fails, start with no flags and show a warning in the session.
- REST `GET /workspaces/{ws}/extensions?project=` (`View`) and the global view for instance admins.
- UI: "Extensions" pages in the workspace and Instance groups: the packages list (add and remove entries of the layer `packages`), one card for each extension (source, commands, tools, flag controls, the settings form from its schema with the WI-058 widget). A note that changes apply to new sessions.
- Document the `package.json` convention in `docs/design.md` and in a short `docs/extensions.md` for extension authors.

## Acceptance criteria

- Runner tests with a fake pi and a fake extension tree; a test that an unknown flag is not passed.
- Server API tests. GPUI tests: add a package entry and save; set a boolean flag and a settings value from a schema.
- A check on the local stack with one real third-party extension (a small local test extension under `docker/runner/pi/examples/` is fine).
- Root and `ui/` pass fmt, clippy and tests.

## Log

### Facts checked in the `perry-runner:dev` image (pi 1.7.0, offline)

1. Discovery with the SDK works. `docker/runner/pi/introspect/introspect.mjs` imports `dist/index.js` from the pi package, makes `SettingsManager.create(cwd, agentDir, {projectTrusted: true})` and `new DefaultResourceLoader({cwd, agentDir, settingsManager})`, calls `reload()` and then `getExtensions()`. With `PI_OFFLINE=1` it installs nothing: a package that is not installed is skipped, and `listConfiguredPackages()` gives `installed: false`. The test run took 1.5 s. It found a local package with two flags (boolean and string, with defaults and descriptions), a command and a tool. The `sourceInfo` has `source` (the package path or `npm:` name), `scope` and `baseDir`. The Perry extension is passed with `--extension`, so discovery does not list it.
2. An unknown settings key reaches `pi.getSettings()`. A fixture extension (`docker/runner/pi/examples/perry-options-example`) read `perryOptionsExample` from the agent `settings.json` in a real `pi --mode rpc`, and the `perry-hello` command showed the values. The `perryExtensionFlags` key does not break pi.
3. A flag that an extension registers works with `--perry-example-loud` and `--perry-example-name Zed`. `--nope-flag` gives `Error: Unknown option: --nope-flag`, so the check of the flag list is required.

### Plan

Codex (gpt-6.1-terra, design role) made a plan of 10 commits. I followed it.

1. `protocol`: runner messages `extensions {cwd}` and `extensions_result`, and the REST types.
2. `docker`: copy the introspection script into the image.
3. `runner`: `extensions.rs` runs Node with a 20 s limit, a heap limit and a size limit on the output. `TtlCache` for 60 s, cleared by `sync_config` and `write_layers`.
4. `layers`: `perryExtensionFlags` merges by flag name (the workspace wins, also for `false`).
5. `runner`: at each pi start, read the merged flags and pass only flags that the discovery lists. A strict name grammar and a deny list for pi's own options. On a discovery failure, start with no flags and send a session warning.
6. `server`: `GET /workspaces/{ws}/extensions?project=` (`View`) and `GET /extensions` (admins). 501 `runner_outdated` for an old runner.
7. `client-core`: calls and a cache.
8. `fixture`: both endpoints.
9. `ui`: the Extensions pages with the `SchemaForm` widget, one Save, `If-Match`.
10. `docs`: `docs/extensions.md` and `docs/design.md`.

Risks from the review: a symbolic link in the schema path (resolve real paths), flag injection (grammar and deny list, no shell), discovery runs extension code (limits and process cleanup), a stale discovery result at start (check the generation again), no secret values in the discovery answer.

### Review

Codex (gpt-6.1-terra, review role) reviewed `git diff main...HEAD` and found one P1 and one P2 finding. Both are fixed.

- P1: the server scrubbed `user:password@` only in the package and extension sources. The discovery errors, warnings and paths, and the text of a failed discovery, could repeat a source URL with a token, and a viewer can read them. `scrub_credentials` now works on any text (all URLs in it), and the server applies it to every text field of the answer. Tests: a unit test with URLs in a longer text, and an API test with credentials in the errors, the path and the failure text.
- P2: the runner cleared the discovery cache only after a layer write. A pi start during the write could read the new flag values and trust an old cached discovery, and pi would get a flag that no extension registers (pi stops with `Unknown option`). The runner now clears the cache before the write too (`write_layers` and `sync_config`), so any run that overlaps a write fails the generation check and tries again. Test: `a_write_during_the_run_makes_the_start_try_again`.

No P3 finding was open. I did not run a second review round.

### Done

What I did (commits in order, see `git log`):

- `docker`: `docker/runner/pi/introspect/introspect.mjs` (and its test) and a `COPY` line in `docker/runner/Dockerfile` (`/opt/perry/pi/introspect/introspect.mjs`).
- `protocol`: `crates/perry-protocol/src/extensions.rs` (`ExtensionsInfo` and parts, `EXTENSION_FLAGS_KEY`), runner messages `extensions` and `extensions_result` (new variants only). The two protocol versions are unchanged.
- `runner`: `extensions.rs` (discovery with Node: 20 s, a 384 MiB heap, 4 MiB output, process group kill; the 60 s `TtlCache`; the flag selection; the `ArgsHook`), config `PERRY_NODE_BIN` and `PERRY_INTROSPECT_SCRIPT`, `SessionConfig::{extra_args, args_hook}`, `start_live` asks the hook at each process start (start, restart, reload). A failed hook starts pi with no flags and publishes a `notify` warning event.
- `layers`: a test only. The normal deep merge already gives the rule (merge by flag name, the workspace wins, also `false`).
- `server`: `api/extensions.rs` with `GET /workspaces/{ws}/extensions?project=` (`View`) and `GET /extensions?workspace=` (instance admins), 501 `runner_outdated`, a failed discovery as a 200 answer with `errors`, and the credential scrub.
- `client-core`: `ClientStore::extensions` and `global_extensions` (no cache: the runner caches).
- `fixture`: both routes with three extensions (flags, a schema, a bundled one) and the packages of the layers, and the switches `set_extensions_unsupported` and `set_extensions_failure`.
- `ui`: `model/extensions.rs` (fields, cards, package helpers), `views/settings/extensions.rs` (the page), `SchemaForm::set_group_notes`, and the nav entries `Section::Extensions` and `Section::GlobalExtensions`.
- `docs`: `docs/extensions.md`, `docs/design.md` section 9.6 and the API outline.
- The example package `docker/runner/pi/examples/perry-options-example` (two flags, a command, a tool and a settings schema).

Decisions and differences from the work item:

- Discovery and the packages state: the script runs with `PI_OFFLINE=1`, so it never installs a package. A package that is not installed shows "Not installed yet" and its extensions show after the first session start has installed it.
- A page card is a group of one `SchemaForm`: the form is one entity for the whole page, and its group note holds source, commands and tools. Extensions with no option and the bundled Perry extension are in one short card "Extensions without options".
- The flag controls and the settings form share one form state. Save writes the full `settings.json` (sorted keys, two-space indents) and keeps all other keys, also the object entries of `packages`.
- The Instance page needs a workspace for the discovery (a runner). The server takes `?workspace=`; the page uses the workspace of the settings target or the first workspace. It shows the extensions that load in that workspace.
- The page does not show Instance values on a workspace page (the pi values endpoint hides unknown global keys). It says so.
- A reader (no config edit right) sees the extensions list only. The page does not read the layer file for a reader.
- A string flag goes to pi as one argument `--name=value`, so a value that starts with `-` or `@` stays a value.
- The script reads `package.json` > `perry.settings.schema` with real paths and refuses a path that leaves the package. The runner refuses a settings key that is a key of the pi schema or `perryExtensionFlags`.
- A settings key that pi does not know is not removed by the Perry layer merge (checked in the image: `pi.getSettings()` returns it).

What I did not do:

- No check on the shared local stack (the orchestrator does that, see below). I did not build a runner image.
- No UI for flag values of a project layer (the project layer is the repository `.pi/settings.json`).
- No `pi --help` fallback (the SDK path works, so it is not needed).
- No client core cache for the discovery. The page loads it at each open and after each save.

Test results: `scripts/check-all.sh` (root and `ui/`: fmt, clippy, tests, wasm check), `node --test docker/runner/pi/perry/*.test.mjs` and `node --test docker/runner/pi/introspect/introspect.test.mjs` pass, and `ui/web/build-web.sh release` builds. Numbers: `scripts/check-all.sh` ran 1324 tests with 0 failed (after the merge of `main`, which had only doc changes). The first run found one old nav test (`the_navigation_has_groups_and_the_instance_group_is_for_admins`) that needs the new `Extensions` entry; I fixed it. `ui/web/build-web.sh release` built the wasm bundle.

### Live check for the orchestrator

After the merge, rebuild the server and the runner image, and recreate the runner of the test workspace (an old runner answers 501 `runner_outdated`).

1. Check that the image has the script: `docker exec <runner> ls /opt/perry/pi/introspect/introspect.mjs`, and that `node /opt/perry/pi/introspect/introspect.mjs /usr/local/lib/node_modules/@earendil-works/pi-coding-agent /ws /ws/.agent | tail -1 | jq .` prints JSON with `extensions` and `packages`.
2. Install the example as a local package (see `docker/runner/pi/examples/perry-options-example/README.md`):
   - `docker exec <runner> mkdir -p /ws/ext`
   - `docker cp docker/runner/pi/examples/perry-options-example <runner>:/ws/ext/perry-options-example`
   - In Settings > Extensions of the workspace, add `/ws/ext/perry-options-example` and Save. The row shows "Installed, version 0.1.0" after a reload of the page. Also try `npm:does-not-exist@1`: it shows "Not installed yet" and the session start still works (pi skips it after a failed install; this needs a look because the runner may have no network).
3. The card "perry-options-example" shows the flags `--perry-example-loud` and `--perry-example-name` and the settings rows greeting, repeat, style, names. Set the flag, `greeting` = `Hi`, `repeat` = 2, and Save. `GET /api/v1/workspaces/{ws}/config/files/settings.json` shows `perryExtensionFlags` and `perryOptionsExample`.
4. Start a new session and send `/perry-hello`: the toast shows the greeting in upper case, twice. In the runner, `pgrep -af perry-example` or the pi process arguments show `--perry-example-loud`.
5. Unknown flag: in Config files, write `"perryExtensionFlags": {"nope": true, "perry-example-loud": true}` by hand. A new session must start, and the process arguments must not have `--nope`.
6. Broken discovery: make the extension throw (for example add a syntax error to `/ws/ext/perry-options-example/index.ts`). The page shows the load error, the packages list still works, and a session with a flag value starts with no flag (the session shows a warning toast only if discovery itself failed).
7. Instance page (admin): Instance > Extensions lists the same extensions and edits the global layer. Check that a workspace value replaces a global value for the same flag.
8. As a viewer: Settings > Extensions shows the extensions, no form, no Save.
9. Phone width 390 px at DPR 1 and 3: the page scrolls, the Remove and Add buttons tap, and the form rows fit.
10. Credentials: add `git:https://user:token@example.com/x/y.git` to the packages and check that the page and `GET .../extensions` as a viewer show `https://example.com/x/y.git` only.

### Orchestrator live check (2026-11-29)

The check used the local stack, the new runner image and the workspace Demo with `strata`.

- Steps 1–3 pass. The package row shows "Installed, version 0.1.0". The card shows both flags and the four settings rows. Save wrote `packages`, `perryExtensionFlags` and `perryOptionsExample` to the workspace `settings.json`.
- Step 4 passes. The tool `perry_example_greeting` returned `HI WORLD` two times, so the flag, `greeting` and `repeat` reached pi.
- Step 5 passes. With `nope: true` the session started. A string flag with the value `Bob; rm -rf /` reached pi as one argument.
- Step 6: discovery shows the parse error, and the packages list still works. A new session fails, because pi itself stops when an extension does not load ("Start without extensions using pi -ne"). This is pi behavior, not a Perry bug.
- Step 7 passes. The Instance page shows the packages of the other layer as read only.
- Step 8 passes through the API. A viewer gets 200 from `GET .../extensions` and 403 for a write to `settings.json`.
- Step 9 passes at 390 px. The form fits, and the page scrolls.
- Step 10 passes. `GET .../extensions` and `GET /extensions` show `git:https://example.com/x/y.git` with no token.

Findings:

- The banner "Extension options saved." stays after a later edit and after a move to another page.
- The text "Perry never runs `pi install`" shows the backticks as literal text.
- A session with a broken extension shows only `status: error`. The entries endpoint answers 502 with the pi error. The UI could show the pi hint.

## Follow-ups

- Show the Instance flag and settings values on a workspace page (needs an endpoint that gives the global values of the keys that extensions declare, with the redaction rules of WI-057).
- Match a relative local package path (the merge makes it absolute) with the discovery entry, so that the page shows its installed state.
- A project layer page for flags (the repository `.pi/settings.json`).
- A way to install a package into the runner from the page, with the output of the install. Perry still never runs `pi install` for a layer.
- If a session start needs the flags of a package that is not installed yet, the first start runs without them (offline discovery). A second start after the install has them.
- Discovery runs extension code. An OS memory limit (cgroup) would be stronger than the Node heap limit.
- Clear the "Extension options saved." banner when the user edits again or opens another page.
- Do not show literal backticks in the Packages help text.
- Show the pi load error of a broken extension in the session view.
