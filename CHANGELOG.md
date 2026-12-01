# Changelog

All notable changes to Perry are in this file. Each version has a heading in the form `## [x.y.z] - date`. The release workflow uses the text under the heading of the tag as the release notes.

## [0.0.1] - 2026-11-30

The first public release. It is an early release: expect rough edges.

### Added

- The Perry server (`perry-server`) with the API, the sign-in (OIDC) and the database. It makes one workspace container for each workspace.
- The workspace container image (`perry-workspace`) with pi, git worktrees and terminals.
- A compose stack for the server host (`perry-deploy-0.0.1.tar.gz`). `setup.sh` checks the host, pulls the images and makes the keys and the config. The stack includes Authelia and Caddy.
- Multi-arch container images (`linux/amd64` and `linux/arm64`) on `ghcr.io/ssttevee`: `perry-server`, `perry-workspace` and `perry-executor`.
- Desktop apps for macOS (arm64 and x86_64), Windows (x86_64) and Linux (x86_64 and aarch64). The apps are not signed.
- The web client, also as a PWA for Android and other devices. The server can serve it.
- The hosted client on GitHub Pages: <https://ssttevee.github.io/perry-agent/>. It connects to any Perry server over HTTPS, with a sign-in that uses PKCE. A client can have many servers.
- `perry-executor` for Linux, macOS and Windows, with `install`, `uninstall` and `doctor` commands. The scripts `install-executor.sh` and `install-executor.ps1` install it in one command.
- Executors on other machines (`run_on`), with the Add executor dialog in Settings.
- Config: `[docker] workspace_image` and the setting `PERRY_WORKSPACE_IMAGE`. The old names `runner_image` and `PERRY_RUNNER_IMAGE` still work. The server logs a warning for `runner_image`.
- `SHA256SUMS` for all release files.
- Docs: the README, the concepts and requirements page, the deploy guide, the executors guide and the release guide.

### Known limits

- No code signing and no notarization. See the README for how to open the apps.
- No auto-update for the apps and the executors.
- The hosted client keeps its tokens in `localStorage`.
- No native Android or iOS app.
