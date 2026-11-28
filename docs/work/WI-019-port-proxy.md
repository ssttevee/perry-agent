# WI-019: Workspace port proxy

- Status: todo
- Wave: 3
- Depends on: WI-010, WI-013
- Path: `crates/perry-server`
- Branch: –

## Goal

Expose ports of services in a workspace at `https://<port>--<workspace>.<base-domain>` for members of the workspace (design section 8.3).

## Acceptance criteria

- HTTP and WebSocket proxy with membership check. A test with a fake upstream.

## Log

## Follow-ups
