# WI-067: LAN mode for phone tests

- Status: done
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

### Review

Codex (gpt-6.1-terra, high) reviewed the diff. Findings and fixes:

- P1: `lan.sh off` removed its state before the restart worked, so LAN ports could stay open while `status` said off. Now `off` keeps the state and the `.local` backups until the restart and the bind check pass. If the restart fails, it warns that the ports can be open.
- P2: the rollback covered only the stack start. Now a snapshot is taken first, and an EXIT trap restores it after any failure. It also removes `.local` files that this run made.
- P2: stale `.local` backups after a failed first `on`. Fixed by the same rollback.
- P2: Compose gives shell variables priority over `--env-file`, so `PERRY_BIND_ADDR=0.0.0.0 lan.sh off` could leave the ports open. The script now removes the Perry variables from the Compose environment and checks the real bind address after each start (`compose port`).

### Done

- Server: new `auth.identity_issuer`. The ID token issuer is still verified. Only the issuer in the user key `(issuer, sub)` changes. A unit test covers it. Documented in `docs/authelia.md`.
- `deploy/lan.sh on|off|status`: finds the LAN IP (`PERRY_LAN_IFACE`, `PERRY_LAN_IP`), default name `perry.<ip-with-dashes>.sslip.io` (`PERRY_LAN_DOMAIN`), new leaf certificate from the same CA with local and LAN names, marked Authelia block (second cookie domain and redirect URI), server config and `compose.env` from `.local` backups, bind address (`PERRY_LAN_BIND`, default the LAN IP), rollback on failure.
- Caddy serves `/perry-ca.crt` only, on plain HTTP (host port 9080, random loopback port when LAN mode is off). Other paths give 404.
- One name is active at a time, because the server supports one public origin. Data, users and runners are kept.
- WebGPU/WebGL: `gpui_web` uses `wgpu` with the `webgpu` and `webgl` features (Auto backend), so the phone needs WebGPU or WebGL 2.
- README section 2 "Test on a phone".

Tests:

- Live test in an isolated project (own gen dir, port 19443, loopback bind, removed after): local login, `lan.sh on`, login on the LAN name, same user id in both modes; CA download 200; `ca.key`, `/`, and a path traversal give 404; SANs correct; `off` restored loopback and local login with the same id; `PERRY_BIND_ADDR=0.0.0.0 lan.sh off` still bound loopback. Repeated `on` kept one Authelia block.
- `scripts/check-all.sh` passed (merged main). `deploy/e2e.sh` passed (101 s). The user stack was not changed.

Steps for the user:

1. `deploy/lan.sh on` (phone and Mac on the same Wi-Fi, not a guest network). Allow incoming connections for OrbStack if macOS asks.
2. On the phone open `http://<mac-ip>:9080/perry-ca.crt` (the script prints it with the SHA-256 fingerprint). Compare the fingerprint.
3. iOS: allow the profile, install it in Settings, then Settings > General > About > Certificate Trust Settings > enable "Perry local test CA". Android: Settings > Security > Encryption & credentials > Install a certificate > CA certificate.
4. Open `https://perry.<mac-ip-with-dashes>.sslip.io:9443` and sign in as `alice` or `bob`.
5. `deploy/lan.sh off` when done.

Note: the running stack needs the new server image (with `identity_issuer`) before `lan.sh on`. Rebuild with `docker compose -f deploy/compose.yaml --env-file deploy/.generated/compose.env up -d --build`. The compose file change recreates Caddy once (adds the CA port with a random loopback port).

### Orchestrator check (2026-11-29)

Merged as 1f8bcc4. Final deploy with protocol version 4 and a new runner image.

- `lan.sh status` shows local mode, the URL https://perry.localhost:9443, and loopback-only ports.
- In local mode the CA port has a random loopback host port (32773 in this run). `/perry-ca.crt` answers 200 on it. `lan.sh on` sets the fixed port 9080.
- Login and a prompt work after the deploy (`strata` answered "READY").
- Not checked by the orchestrator: `lan.sh on` and a real phone. The user does these steps (see deploy/README.md, "Test on a phone").

## Follow-ups

- The local CA and leaf are valid for 30 days. `lan.sh on` refuses an expiring CA. A `lan.sh renew` helper could remake them without reset.
- The scripted login test for LAN mode is manual. Add it to `e2e.sh` if LAN mode becomes a regular feature.
