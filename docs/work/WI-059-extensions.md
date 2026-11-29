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

## Follow-ups
