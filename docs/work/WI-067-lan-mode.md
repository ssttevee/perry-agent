# WI-067: LAN mode for phone tests

- Status: in-progress
- Wave: 15
- Depends on: —
- Path: `deploy/`, `docs/`, `crates/perry-server` (only if the server needs a second public origin)
- Branch: `ssttevee/lan-phone-testing`

## Goal

Let a phone on the home LAN open the local stack and sign in, so that the user can test the web client on a real phone. Now the proxy listens only on `127.0.0.1:9443`, and Authelia needs a domain name (not an IP) for its cookies and redirect URLs.

## Scope

- A LAN host name that a phone can resolve with no router change. The default: a wildcard DNS name with the LAN IP in it, for example `perry.192-168-1-20.sslip.io` (it needs internet DNS on the phone; `auth.` and `apps.` subdomains resolve too). Let the user set another name (`PERRY_LAN_DOMAIN`, for example a name in the router DNS). Note: macOS mDNS announces only `<host>.local`, not subdomains such as `auth.<host>.local`, so do not use mDNS unless you also publish the extra names; write the reason in the docs.
- Keep the localhost stack working, with its data (database volume, users, sessions, runners). Preferred: the same stack answers both names (Caddy sites, Authelia session cookie domains, OIDC redirect URIs, and the server public origin). If the server supports only one public URL, first find out how much work two origins need (`crates/perry-server` config, OIDC redirect URI, CORS, cookie and WebSocket origin checks). If that is too large, give a documented switch of the one stack between the two names that keeps the database and the user identities. Ask codex which way is better in the plan step.
- Publish the HTTPS port on the LAN only in LAN mode (`PERRY_BIND_ADDR=0.0.0.0` or the LAN IP).
- The TLS certificate must cover the LAN names (regenerate the leaf certificate from the existing local CA; keep the CA, so the Mac keeps its trust).
- Phone trust: serve the local CA certificate for download (for example `http://<lan-ip>:<port>/perry-ca.crt` on a plain HTTP port, or a page on the HTTPS site with a note to accept the warning once). Write the iOS steps (install the profile, then Settings > General > About > Certificate Trust Settings > full trust) and the Android steps.
- A script or a `setup.sh` option to turn LAN mode on and off (for example `deploy/lan.sh on|off|status`), which finds the LAN IP of the Mac (`ipconfig getifaddr en0`, with a way to choose another interface), prints the URL and the CA download URL.
- Docs: a "Test on a phone" section in `deploy/README.md`. Also note that the web client needs WebGPU or WebGL in the phone browser (check what `gpui_web` uses).

## Acceptance criteria

- With LAN mode on: from the Mac, `curl --resolve` (or Chrome) to the LAN name over the LAN IP gets the app, and the full login with Authelia works at the LAN name. The localhost URL still works, with the same data (or the documented switch works both ways).
- With LAN mode off: the port listens on loopback only again.
- `deploy/e2e.sh` still passes (it uses its own generated directory).
- The user checks on a real phone after the merge (the orchestrator asks).

## Log

### Plan

Codex advised a documented switch, not two origins at once. The server has one `base_url`, one `auth.issuer` and one `proxy.base_domain`, and Authelia derives the issuer from the request host. The plan:

- Add `auth.identity_issuer` to the server. The server still verifies the real issuer. It then stores the configured value in the user key `(issuer, sub)`. Users keep their ID in both modes.
- Add `deploy/lan.sh on|off|status`. It keeps the CA and the secrets, makes a new leaf with both name sets, adds a marked block to the Authelia config (cookie domain, redirect URI), rewrites `perry-server.toml` and `compose.env` from `.local` backups, and recreates the stack. It rolls back if the start fails.
- Add a plain HTTP Caddy site that serves only `/perry-ca.crt`.
- Test with a separate generated directory and project.

## Follow-ups
