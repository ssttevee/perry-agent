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

## Follow-ups
