# WI-170: The Docker data of a workspace in the data folder

- Status: todo
- Wave: – (backlog)
- Depends on: – (WI-163 added the data folder)
- Path: `crates/perry-server` (`docker/runtime.rs`, the container creation), `docs/install-manual.md` section 6.1, `docs/design-v11.md` section 2
- Branch: –

## Goal

The workspace container runs its own Docker daemon. Its data (`/var/lib/docker`) is the named volume `perry-ws-<id>-docker` (`docker/runtime.rs`). WI-163 moved `/ws` to a host folder when `[docker] workspace_data_dir` is set, but the Docker data stayed in the volume. On a host where the Docker storage is small, an image build in the workspace fills the Docker storage of the host. That storage is shared with the other containers of the host.

To develop Perry with Perry, an agent builds the Perry images in the workspace (`scripts/release/images.sh`). These builds need many GB.

Priority: low. It matters only for a host where the Docker storage is small and the data folder is on another disk.

## Scope

1. When `workspace_data_dir` is set, bind a host folder at `/var/lib/docker` in place of the volume. Use a folder next to the workspace folder, not in it (for example `<dir>/<ws id>.docker`), so that `/ws` does not show the Docker files. Make the folder when it is missing.
2. Do not copy the old volume. The Docker data is a cache (images and build layers). The old volume stays, as the old `/ws` volume does in WI-163. Log once that it can be removed.
3. Removal of a workspace removes the folder, as it removes the volume today. Use the same helper container as WI-163 if the files belong to root.
4. Without `workspace_data_dir`, nothing changes.
5. Docs: the file system of the folder must work with overlayfs (ext4, xfs with `ftype=1`, btrfs, zfs 2.2 or later). The rules of `docs/install-manual.md` section 6.1 apply. Update `docs/design-v11.md` section 2.
6. Tests with the fake Docker of the tests: the bind with the setting, the volume without it, the removal.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log

## Follow-ups
