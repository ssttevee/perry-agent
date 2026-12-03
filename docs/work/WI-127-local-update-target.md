# WI-127: Self-update to a local image

- Status: done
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

What I did:

- `update/mod.rs`: `resolve_images` now returns the images and a `PullPlan` (one flag per image). An image from a tag is pulled. An image name (API fields, or the single field) uses the local image and pulls only when `inspect_image` finds nothing. `prepare_and_launch` takes the plan, gets the images (the server image first), and ends with `failed` before the backup when a pull fails. The updater image of the Compose mode is always pulled. The plan lives in the task. A restart does not need it (`recover` does not run `prepare_and_launch` again).
- One field: a `tag` value with `/` or `:` is the server image name. The workspace and executor names come from `sibling_image` (same prefix and tag). A registry port is not a tag. A server image with a digest and no tag needs explicit workspace and executor images (the executor is not needed in the one-container mode). The row has no tag for an image name. The API fields are the same.
- Same image: `UpdateSettings.running_image_id` (Compose and one container). After the server image is available, the update fails before the backup when its image ID is equal. A tag that moved to the running image fails the same way.
- Workspace override: `retag_workspace_image` (now a free function in `settings.rs`) uses the registry prefix and the tag of the new workspace image, not always the registry of the tags. The override image follows the same pull rule.
- `perry_update` tool (`update.ts`) and the Updates page: text for "a tag or a full server image name". The wire field is still `tag`.
- Docs: `docs/install-manual.md` section 8 (new part "Update to a local image" with `docker save` and `docker load`), `deploy/README.md` section 1c, `docs/design-v8.md` section 7 (notes for WI-127).
- Tests (all in `update/tests.rs`, `settings.rs`, `update.test.mjs`): a local image name is not pulled; a missing image name is pulled; a tag is pulled although the image is local; a missing image that cannot be pulled stops with no change; the single field gives the right workspace and executor image; checks of bad names and of a digest; the same image ID is refused (Compose, one container, a moved tag); a retagged override follows the new registry; no executor image in the one-container mode; `sibling_image`; the tool posts an image name.
- Review by a codex child. I fixed the executor image in the one-container mode. I did not change one finding: when the image ID of the running server is not known (no own container found in the Compose mode), the same-image check is skipped with a warning. A failure would stop every update in such a setup.
- Checks on this machine (macOS): `scripts/check-all.sh` ended with `All checks passed.` One earlier run failed on the known flaky test `removes_only_old_checkouts` (the lock of the temporary directory) and on `ui: cargo fmt --check` (fixed).

What I did not do:

- I did not run `scripts/check-all.sh` on Linux and Windows (the orchestrator does).
- No live update with a real `docker save` / `docker load` image, and no second machine.
- No image builds. No `deploy/e2e.sh` run (the Compose path of `update.sh` did not change).
- No UI test for the new text.

What the orchestrator must check:

- `scripts/check-all.sh` on Linux and Windows.
- A live Compose update and a live one-container update with a local dev image (`docker load`, then the full server image name) and with a tag, and an update to the same image (it must fail at once with "already runs this image").
- The workspace and executor images of a dev build must be local too (same name pattern and tag). The Compose mode needs the executor image.

What the user must test:

- Copy a dev build with `docker save` and `docker load` to the other machine. Type the full server image name in Settings > Instance > Updates. The update must start with no pull of that image, and must end `done`.
- Do this first with the build that has this change. The OLD server runs the pull step, so a server without this change still pulls and fails for a local-only image.

### Orchestrator checks after the merge

- `scripts/check-all.sh` on Linux (dev workspace container): all steps ok except one UI test, `views::sidebar::tests::the_thread_menu_archives_and_deletes_after_a_confirm` ("timeout: the delete"). It passed 5 times alone and in 2 more full runs of the UI tests. This item did not change the sidebar, so the cause is the load of the machine.
- macOS: the child run on the branch passed. `main` had no other changes.
- Windows: not run. The Windows executor is offline.

### Live check (2026-12-03)

- A server in the one-container mode ran `0.0.2-dev.2`. I built amd64 dev images `0.0.2-dev.4` from `main` (with WI-133), saved them with `docker save` and loaded them on the server host with `docker load`. No registry had these images.
- The update with the full server image name in Settings > Instance > Updates used the local images and finished with success.
- A second update, `0.0.2-dev.4` to `0.0.2-dev.5`, also finished with success. The update kept a new environment variable of the server container.
- A third update, `0.0.2-dev.5` to `0.0.2-dev.6`, started with `POST /admin/update` (a desktop token of an admin), finished in about 8 s. The workspace container moved to the new image at its next start.
- Updates to `0.0.2-dev.7` and `0.0.2-dev.8` (images streamed with `ssh host 'gunzip -c | docker load' < file`) finished in about 10 s each. After the dev.8 update, the workspace runner was busy (`recent_use`, a read 4 s before) and kept the old image. The server made the container again with the new image about 35 s later.
- Not checked yet: a rollback with a broken image.

## Follow-ups

- Show the image ID check and the local or pulled source of each image in the update log or in the row.
- Fail (or ask) when the image ID of the running server is unknown in the Compose mode.
- Let the Updates page show the workspace and executor images that it will use for a server image name, before the click.
- The UI test `the_thread_menu_archives_and_deletes_after_a_confirm` timed out once on Linux under load. Watch it; add it to the flaky list if it fails again.
- The Updates page and `/api/v1/version` show `0.0.1+unknown` for a dev image of `scripts/release/images.sh --version 0.0.2-dev.5`. The script sets only the OCI labels. It does not pass `PERRY_BUILD_ID`, and the server version comes from `Cargo.toml`. Pass the version and the revision to the build, so that the user can see which build runs.
