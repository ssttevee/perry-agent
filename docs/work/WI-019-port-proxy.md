# WI-019: Workspace port proxy

- Status: in-progress
- Wave: 3
- Depends on: WI-010, WI-013
- Path: `crates/perry-server`
- Branch: ssttevee/workspace-port-proxy

## Goal

Expose ports of services in a workspace at `https://<port>--<workspace>.<base-domain>` for members of the workspace (design section 8.3).

## Notes from earlier items

- Own a new module `src/proxy/`. Expose a router or tower service and a host matcher. WI-021 wires it into the app. Do not edit `main.rs`.
- Resolve the upstream with `WorkspaceRuntime` (WI-013): the target is `perry-ws-<id>:<port>` on `perry-net`. Check membership with `Db::member_role` and the auth identity (`identity::AuthenticatedUser`).
- Add the base domain for proxy hosts to the config in a small, additive step.

## Acceptance criteria

- HTTP and WebSocket proxy with membership check. A test with a fake upstream.

## Log

## Follow-ups
