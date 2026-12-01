# WI-117: Bootstrap the Perry dev workspace and the first full loop

- Status: todo
- Wave: 36
- Depends on: 111, 112, 113, 114, 115, 116
- Path: the live stack, `docs/dev-with-perry.md`
- Branch:

## Goal

See `docs/design-v8.md` section 2. The orchestrator and the user set up the "Perry dev" workspace on the live stack and run the full loop once: change, checks on three OSes, images, update, continue.

## Scope

- Turn on the dev profile on the live stack. Build and push the first dev images by hand.
- Make the workspace "Perry dev" with `perry-workspace-dev` and the limits. Add the Perry repository (GitHub access through a workspace secret).
- Label the executors `os=macos` and `os=windows`. Set them up for development (`doctor --dev`).
- Run a small real change through the loop. Record the times of each step.
- Write `docs/dev-with-perry.md`: the setup and the loop, for a person and for the agent.

## Acceptance criteria

- One full loop without a manual step between `perry_update` and the result prompt.
- One rollback check with a bad build.

## Log

## Follow-ups
