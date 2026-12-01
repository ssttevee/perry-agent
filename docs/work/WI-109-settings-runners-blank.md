# WI-109: Settings: blank page after Servers, then Runners

- Status: in-progress
- Wave: 31
- Depends on: —
- Path: `ui/perry-ui/src/views/settings/`, the web host if necessary
- Branch: ssttevee/fix-settings-runners-blank

## Goal

The orchestrator found this bug in the WI-107 check (2026-11-30) on the live stack, in the served web client (Chrome 158, 1280x800, user `alice`):

1. Open https://perry.192-0-2-10.sslip.io:9443/ and open Settings.
2. Click App > Servers. The page shows correctly.
3. Click Instance > Runners. The whole canvas becomes empty (a dark grey `#121212` page). Clicks and Escape do nothing. JavaScript still runs (`requestAnimationFrame` fires), and the console shows no error and no page error.

Settings > Runners works when you open it directly from another settings page (for example Demo > General). A reload fixes the page. The build has WI-103, WI-104 and WI-107 merged. WI-104 changed the Add runner dialog, and WI-107 changed the server list.

Also fix this small problem: in the served mode, App > Servers shows "Sign in" for the own server while it is connected with the cookie session. Show it only when the server is not signed in.

## Scope

- Reproduce the bug: in a UI test (`perry-ui` tests with the fixture) if possible, else in the web build with a local server and a headless Chrome of your own.
- Find the cause (for example a panic that the web host does not log, a render loop, or a layout that gets no size), and fix it. If a panic in the wasm build is not logged, make the web host log panics to the console.
- Add a test that fails before the fix.

## Acceptance criteria

- The test passes. Servers, then Runners, shows the Runners page in the web build.
- `scripts/check-all.sh` passes.

## Log

## Follow-ups
