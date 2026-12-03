# WI-127: Self-update to a local image

- Status: in-progress
- Wave: 40
- Depends on: 114, 125
- Path: `crates/perry-server/src/update/`, `crates/perry-server/src/api/updates.rs`, the `perry_update` tool, `ui/perry-ui/src/views/settings/updates.rs`, `docs/install-manual.md`, `deploy/README.md`, `docs/design-v8.md`
- Branch: ssttevee/local-update-target

## Goal

An admin must be able to update the server to an image that is only in the local Docker, for example a dev build that was copied with `docker save` and `docker load`. No registry and no release are necessary.

Now the update always pulls the target images (`prepare_and_launch` in `update/mod.rs`). The API already accepts `server_image`, `workspace_image` and `executor_image`, but the pull of an image that is only local fails. The Updates page accepts only a tag.

## Scope

1. **A full image name:** when the request gives an image name (`server_image`, `workspace_image`, `executor_image`, or the full name in the field of the Updates page), use the local image if Docker has it. Pull only when it is not present. If the image is not present and the pull fails, stop before the first change, as now.
2. **A tag:** keep the pull. A tag can move (for example `latest`), so the server must get the newest image.
3. **One input for a tag or an image name:** the Updates page field and the `perry_update` tool accept a tag or a full server image name. A value with `/` or `:` is an image name. For an image name, find the workspace image (and the executor image in the Compose stack) with the same name pattern and the same tag (see `images_from_server`). The API keeps the separate fields.
4. **The same image:** if the target server image has the same image id as the image of the server that runs now, refuse the update with a clear message. Do this check before the first change.
5. Apply the rules to the Compose mode and to the single-container mode (WI-125).
6. Tests: an image name that is local is not pulled; a tag is pulled; a missing image that cannot be pulled stops the update with no change; a name in the single field gives the right workspace image; the same image id is refused.
7. Docs: `docs/install-manual.md` section 8 (add the `docker save` / `docker load` procedure for a dev build), `deploy/README.md` section 1c, `docs/design-v8.md` section 7.

## Out of scope

- Image builds and a real update on a second machine. The orchestrator and the user do this after the merge.
- A release. Do not push tags or images.

## Acceptance criteria

- The tests of the scope pass.
- `scripts/check-all.sh` passes on Linux. The orchestrator runs it on macOS and Windows.

## Log

## Follow-ups
