# WI-109: Settings: blank page after Servers, then Runners

- Status: done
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

**The cause is not found.** I could not reproduce the blank page.

What I tried:

- A native test (`runners_draws_after_servers`): Servers, draw, Runners, draw. It passes. It does not fail before the fix, so it is only a guard.
- The web build (release, no wasm-opt) with the fixture, in a headless Chrome 158 of my own. The proxy `ui/web/scripts/serve-fixture.mjs` does not answer `web_client`, so I used a local copy that does. The fixture user was an admin (`PERRY_FIXTURE_ADMIN=1`, new). Servers, then Runners drew correctly at DPR 1 and DPR 2, also with fast clicks and repeated switches.
- The live stack: the sign-in with a headless Chrome was refused by the tool permissions. I did not work around it.
- A codex design child read the code. It found no proof. Its hypotheses: shared `settings-scroll` element state, a data-dependent panic, a stale Servers focus.

What I changed:

- `web: log panics to the browser console`. The wasm build uses `panic=abort`. A panic in a draw stops the page and the console stays empty. This matches the report. The next occurrence shows the message.
- `ui: show Sign in only for a server that is not signed in` (`sign_in_shown`, with a unit test).
- `PERRY_FIXTURE_ADMIN=1` for the fixture binary.

What I did not do: a fix for the blank page. I skipped the codex review of the diff because the diff is small and has no fix for the main bug.

### Orchestrator result (2026-11-30)

The bug was not in Perry. The orchestrator's puppeteer script chose the tab by its URL (`localhost:8095` or the Authelia host). After a `goto` to the live stack, no tab matched, so the next run of the script opened a new empty window (`about:blank`) and took its screenshots there. The "blank page" was that empty window: it had no canvas and its location was `about:blank`. With the correct tab, Servers then Runners drew correctly in 6 of 6 tries, also after resizes and pixel ratio changes.

The panic log and the "Sign in" change of this item stay: they are useful. The orchestrator confirmed on the live stack that the own server shows no "Sign in" while it is connected.

## Follow-ups

- Reproduce on the live stack with the new panic hook (WI-109 build), and read the console. If a panic shows, fix it and add a test.
- If the console is still empty, suspect a GPU or draw failure of wgpu (the canvas shows the clear colour, and `requestAnimationFrame` runs). Check the real Chrome with a retina display (DPR 2) and the GPU process log.
- Make `ui/web/scripts/serve-fixture.mjs` answer `api/v1/version` with `web_client: true`, so that the fixture runs in served mode.
