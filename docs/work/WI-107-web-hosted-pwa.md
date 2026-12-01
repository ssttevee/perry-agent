# WI-107: Web client: hosted mode, many servers and PWA

- Status: in-progress
- Wave: 31
- Depends on: 106
- Path: `ui/web/`, the web host in `ui/perry-ui`, `crates/perry-client-core` (auth for the web), `scripts/release/web.sh`, `.github/workflows/web.yml`
- Branch: ssttevee/web-hosted-pwa

## Goal

See `docs/design-v7.md` sections 2, 7 and 8. One web bundle works when a Perry server serves it and when GitHub Pages serves it (the hosted client). It can be installed as a PWA on Android.

## Scope

- Mode check at start with `api/v1/version` on the own origin (relative URL). Served mode: the own server is always in the list and cannot be removed; it keeps the cookie session. Hosted mode: no built-in server.
- Many servers in the web client, as in the desktop app (the server list, Manage servers, add by URL). Sign-in to a server on another origin with the WI-106 flow (redirect to the server, back to the client page with the code, token exchange with PKCE). Keep the tokens in `localStorage`. The API and WebSocket calls use the bearer token for these servers.
- The add-server dialog explains a failed connection: HTTPS needed, the CA must be trusted on the device, the server must trust the origin of the client (`trusted_client_origins`).
- All URLs in the bundle are relative, so that it works at `https://ssttevee.github.io/perry-agent/`. Check this with a local static server under a path prefix.
- PWA: the manifest, the icons (from `assets/icon/` of WI-103; if WI-103 is not merged yet, use a placeholder and write it in the log), and a service worker as in design-v7 section 8.
- `scripts/release/web.sh`: build the bundle and make `perry-web-<version>.tar.gz`. `.github/workflows/web.yml` (`workflow_call` and `workflow_dispatch`): build it and upload it as an artifact.

## Acceptance criteria

- Tests for the mode check and the server list rules.
- Chrome check by the orchestrator: the bundle under a path prefix on a local static server (hosted mode) adds the live stack (`https://perry.192-0-2-10.sslip.io:9443`, which must have the local static origin in `trusted_client_origins`), signs in and shows sessions. The served mode on the live stack still works. Chrome shows the app as installable (manifest and service worker without errors).
- `actionlint` passes.
- `scripts/check-all.sh` passes.

## Log

## Follow-ups
