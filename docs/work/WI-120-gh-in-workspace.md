# WI-120: The GitHub CLI in the workspace image

- Status: in-progress
- Wave: 36
- Depends on: 111
- Path: `docker/runner/Dockerfile`, `docker/workspace-dev/Dockerfile` (only if needed), `docs/`, tests of the image (if they exist)
- Branch: ssttevee/persist-gh-auth-workspace

## Goal

An agent in a workspace can use `gh` (pull requests, issues, CI logs) and `git push` to GitHub. The user signs in one time with `gh auth login` in a Perry terminal. The sign-in must stay after a recreate of the workspace container, for example after a self-update (WI-114).

## Facts

- `HOME` in the workspace container is `/root`. It is not on the volume `/ws`, so a recreate removes `~/.config/gh` and `~/.gitconfig`.
- Perry already has the secret kind `git.<host>` (`docs/design.md`, secrets). The runner writes it to a credential file for git. This item does not replace it.

## Scope

- Install `gh` from the official GitHub apt repository, with a pinned version, in the base workspace image `docker/runner/Dockerfile`. The dev image gets it from the base image.
- Set `GH_CONFIG_DIR=/ws/.config/gh` in the image, so the sign-in stays on the volume.
- Make git use `gh` as the credential helper for `https://github.com`, in the system git config of the image (`git config --system`). A `git.github.com` secret must still work. Find the correct order of the helpers, and write it in the log.
- Write a short section in `docs/` (where the workspace secrets are explained): sign in with `gh auth login`, or use a `git.github.com` secret.

## Acceptance criteria

- The image builds for `linux/amd64` and `linux/arm64` (a local build of one arch is enough, plus `docker buildx` check of the other if possible).
- In a container of the new image: `gh --version` works, and `gh auth status` reads `/ws/.config/gh`.
- `scripts/check-all.sh` passes.
- The orchestrator checks it live after a self-update: sign in, recreate, `gh auth status` still shows the sign-in.

## Log

## Follow-ups
