# WI-059: Extensions and dynamic options

- Status: todo
- Wave: 17
- Depends on: WI-057, WI-058
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-layers`, `crates/perry-client-core`, `ui/perry-ui`, `ui/fixture`, `docker/runner`
- Branch: —

## Goal

List the pi packages and extensions of a workspace, and show their options as forms: flags from introspection, and settings from the Perry `package.json` convention. See `docs/design-v4.md` section 6 and section D of `docs/research/pi-1.7-parity.md`.

## Scope

- First check in the `perry-runner:dev` image that the SDK path works: `DefaultResourceLoader({cwd, agentDir})`, `reload()`, `getExtensions()`, with the project trust that Perry forces. Write the result in the log. Fallback: parse "Extension CLI Flags:" of `pi --help`.
- An introspection script in the runner image. Runner request `extensions {cwd}` → `extensions_result {extensions: [{path, package, bundled, flags, commands, tools, settings?: {key, schema}}], packages: [{source, installed, version?}]}`. Use the WI-060 short-process helper rules for the cache (60 s, dropped by `sync_config`).
- Flag values from the merged layer key `perryExtensionFlags`. At each pi start, pass only flags that a loaded extension registers; log and skip the others.
- REST `GET /workspaces/{ws}/extensions?project=` (`View`) and the global view for instance admins.
- UI: "Extensions" pages in the workspace and Instance groups: the packages list (add and remove entries of the layer `packages`), one card for each extension (source, commands, tools, flag controls, the settings form from its schema with the WI-058 widget). A note that changes apply to new sessions.
- Document the `package.json` convention in `docs/design.md` and in a short `docs/extensions.md` for extension authors.

## Acceptance criteria

- Runner tests with a fake pi and a fake extension tree; a test that an unknown flag is not passed.
- Server API tests. GPUI tests: add a package entry and save; set a boolean flag and a settings value from a schema.
- A check on the local stack with one real third-party extension (a small local test extension under `docker/runner/pi/examples/` is fine).
- Root and `ui/` pass fmt, clippy and tests.

## Log

## Follow-ups
