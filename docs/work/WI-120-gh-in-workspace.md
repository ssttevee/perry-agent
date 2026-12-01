# WI-120: The GitHub CLI in the workspace image

- Status: done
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

What I did:

- `docker/runner/Dockerfile`: install `gh` 2.106.0 from the official GitHub apt repository in the runtime stage. The version is the build arg `GH_VERSION`. The signing key is checked against the build arg `GH_KEYRING_SHA256`. Both architectures (amd64 and arm64) have this version in the repository, with the same key.
- Same file: `ENV GH_CONFIG_DIR=/ws/.config/gh`. The system git config has `credential.https://github.com.helper` and the same for `gist.github.com`. The value is `!/usr/bin/gh auth git-credential`.
- `docker/runner/README.md`: new section "GitHub access", and the two new build args. `docs/design.md`: one sentence in the secrets list. `docker/runner/smoke-test.sh`: checks for `gh`, `GH_CONFIG_DIR` and the system helper.

Order of the helpers (tested in a container of the new image, with a real `git credential fill`):

- Git reads the system config first. Perry adds its `store` helper through `GIT_CONFIG_*` (command scope), which comes last. So the `gh` helper runs first.
- Not signed in: `gh` gives nothing. Git goes on to the Perry helper, and the `git.github.com` secret works.
- Signed in: the `gh` token wins for github.com. Other hosts use only the Perry helper.
- `git credential approve` and `reject` do not damage the Perry credential file.
- Do not use an empty `helper =` line. It would remove the Perry helper.

What I did not do:

- I did not build for amd64. I built for arm64 only and checked that the amd64 apt package and key exist.
- I did not test a real `gh auth login` (no network sign-in). I used a synthetic `hosts.yml` on `/ws`.
- I did not run `docker/runner/smoke-test.sh` (it needs a privileged run and the inner dockerd). I did not run `scripts/check-all.sh` on macOS-remote or Windows (no `run_on`). The local run was on macOS.

The orchestrator must check:

- Build the image for both architectures in CI. Run `docker/runner/smoke-test.sh`.
- After a self-update on the live stack: sign in, recreate, and run `gh auth status`.

The user must test: run `gh auth login` in a Perry terminal. Then run `git push` to a private GitHub repository with no `git.github.com` secret. Then recreate the container and check that `gh auth status` still works.

Notes: the token is stored as plain text in `/ws/.config/gh/hosts.yml` (no keyring in the container). A `git.github.com` secret does not sign in the `gh` command.

## Follow-ups

- Let a `git.github.com` secret also set `GH_TOKEN` for the `gh` command in the workspace environment (a change in the runner and the server).
- Update `GH_VERSION` and check `GH_KEYRING_SHA256` when a new `gh` release comes out.
