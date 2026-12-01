# WI-108: Release workflow, GitHub Pages and README

- Status: done
- Wave: 32
- Depends on: 102, 103, 104, 105, 106, 107
- Path: `.github/workflows/release.yml`, `.github/workflows/pages.yml`, `.github/workflows/ci.yml`, `README.md`, `CHANGELOG.md`, `docs/release.md`
- Branch: ssttevee/release-workflow-pages-readme

## Goal

See `docs/design-v7.md`. One tag push (`v0.0.1`) builds all assets, publishes the images, deploys the hosted client to GitHub Pages and makes a draft release. The README explains Perry, the requirements, the quick start and how to build each asset.

## Scope

- `release.yml` on `v*` tags: call the reusable workflows of WI-102 to WI-107, collect the artifacts, make `SHA256SUMS`, and make a draft GitHub release with the notes from `CHANGELOG.md`. Check that the tag equals the Cargo version.
- `pages.yml`: deploy the web bundle to GitHub Pages (on release, and by dispatch).
- `ci.yml`: `scripts/check-all.sh` on pull requests and on `main` (Linux; the UI workspace needs its toolchain and the Zed dependencies).
- `README.md`: what Perry is, a screenshot placeholder, the parts and requirements (link `docs/concepts.md`), the quick start (stack, desktop app, hosted client, a runner), the downloads, how to open unsigned apps (macOS Gatekeeper, Windows SmartScreen), and "Build from source" for each asset with the exact commands (the scripts in `scripts/release/`).
- `docs/release.md`: the release steps for the maintainer (bump the version, update the changelog, tag, check the draft, publish, enable Pages once).
- `CHANGELOG.md` with a 0.0.1 entry.

## Acceptance criteria

- `actionlint` passes for all workflows.
- A dry run of the release steps that can run locally (the scripts for this Mac, the checksums).
- The orchestrator runs the workflows on GitHub only after the user approves a push.
- `scripts/check-all.sh` passes.

## Log

### What I did

- `release.yml` (tag `v*`, or a manual dry run). Jobs: `check` (tag equals both Cargo versions, and `CHANGELOG.md` has notes), the calls of `images.yml`, `desktop.yml`, `executor.yml` and `web.yml`, `deploy-archive`, and `draft`. The `images` call has `packages: write`. The `draft` job downloads the artifacts `perry-desktop-*`, `perry-executor-*`, `perry-web` and `perry-deploy`, makes `SHA256SUMS`, uploads the artifact `release-files`, and runs `gh release create --draft --verify-tag` with the notes of the changelog. Only a tag push publishes images and makes the draft. Each manual run (also on a tag) is a dry run: no image push, no release. A version with `-` makes a pre-release.
- `pages.yml` (release published, or manual). It does not build. It downloads `perry-web-<version>.tar.gz` and `SHA256SUMS` from the release, checks the checksum, and deploys the files with `configure-pages`, `upload-pages-artifact` and `deploy-pages`. A pre-release does not deploy. A manual run takes a tag, or the latest published release.
- `ci.yml` (pull request, push to `main`, manual): Linux packages, Zig 0.17.0 with a checksum, both Rust toolchains, and `scripts/ci-check.sh`. That script runs `scripts/check-all.sh`. It runs it once more only when all failed tests are in the known flaky list, and it writes the repeat to the job summary.
- Scripts: `scripts/release/check-version.sh`, `changelog-notes.sh` and `checksums.sh`. `checksums.sh` needs exactly the 15 release files, compares the executor `.sha256` files with the new sums, writes `SHA256SUMS` (`<hash>  <name>`, sorted), checks it, and removes the `.sha256` files.
- `README.md`: what Perry is, the parts, the quick start (stack, desktop, web client, hosted client, PWA, runner), the downloads, the checksums, the Linux libraries, the unsigned-app steps for macOS and Windows, and "Build from source" with the exact commands. The screenshot is a placeholder comment. `docs/release.md`: the maintainer steps. `CHANGELOG.md`: the 0.0.1 entry (date "Unreleased": set it at the release). `scripts/check-all.sh`: the header no longer says "no CI".

### Checks that I ran

- `actionlint .github/workflows/*.yml`: pass. `shellcheck` on my new scripts: pass.
- Tests of the scripts: `check-version.sh` (good and bad tag), `changelog-notes.sh` (good and missing version), `ci-check.sh` with a fake `check-all.sh` (a flaky failure repeats and passes; another failure fails at once).
- Local dry run on this Mac (arm64), output in a temp directory: the macOS arm64 `.dmg`, the executor archives for `aarch64-apple-darwin` and `x86_64-apple-darwin`, the installers, the web archive and the deploy archive. `checksums.sh` (with `PERRY_RELEASE_ALLOW_MISSING=1`, because the other 8 files need other OSes) made `SHA256SUMS` and `shasum -c` passed. The web archive has the manifest, `sw.js`, the icons and `index.html` under one top directory. The deploy archive has no e2e files.
- `scripts/check-all.sh`: pass after the merge of `main` (first run, no flaky failure). The last commits changed only a workflow and docs.
- A codex review found three problems. I fixed all: a manual run on a tag was not a dry run, the Pages environment needs a branch rule for manual runs, and the runner example in the README was not valid shell.

### What I did not do

- I did not run any workflow on GitHub, push, make a tag, or publish an image, package, Pages or release.
- Not built here: the Windows and Linux desktop apps, the Linux and Windows executors, the images. Their workflows come from WI-102 to WI-107 and are untested on GitHub. Expect to fix small things in the first run (the dry run is for this).
- No screenshot in the README (a placeholder comment).
- `pages.yml` and `release.yml` were checked with `actionlint` only. The `gh` commands, the Pages environment rules and the download patterns are not tested.
- The README text about "Open Anyway" and SmartScreen follows the documented system behavior. I did not test it on a downloaded file.

### Steps to run the first release (orchestrator and user)

One-time settings, in GitHub (also in `docs/release.md`):

1. The user approves the push of this branch to `ssttevee/perry-agent`. Merge the branch into `main`.
2. Settings > Pages > Source: "GitHub Actions".
3. Settings > Environments > `github-pages` > Deployment branches and tags: add the tag rule `v*` and the branch rule `main`.
4. Settings > Actions > General > Workflow permissions: "Read repository contents and packages permissions". The workflows ask for their own extra rights.
5. Check that Actions are enabled. The repository must be public (free runners, `ubuntu-24.04-arm`, `macos-14`).

Dry run (no tag, no push of images):

6. Actions > release > Run workflow on `main`. Wait for green. Download the artifact `release-files`: it must have 15 files and `SHA256SUMS`. Fix failures of the called workflows now. Run `scripts/ci-check.sh` once via a pull request to see `ci.yml` pass.

Release:

7. Set the date in `CHANGELOG.md` (`## [0.0.1] - YYYY-MM-DD`), merge to `main`.
8. `git tag -a v0.0.1 -m "Perry 0.0.1"` and `git push origin v0.0.1` (the user approves). `release.yml` runs: images are pushed, and a draft release is made.
9. After the first image push: make `perry-server`, `perry-runner` and `perry-executor` packages public (profile > Packages > Package settings > Change visibility), and check that they link to the repository and that Actions have write access. Test `docker logout ghcr.io; docker pull ghcr.io/ssttevee/perry-runner:0.0.1`.
10. Check the draft: 15 files and `SHA256SUMS`, the notes, `docker buildx imagetools inspect ghcr.io/ssttevee/perry-server:0.0.1` shows amd64 and arm64.
11. Click "Publish release". `pages.yml` deploys <https://ssttevee.github.io/perry-agent/>. Check the page, add a server, and sign in.
12. Test the files by hand that CI cannot test (see the logs of WI-103 to WI-105): stack from the deploy archive, Windows and Linux apps, runner install on Linux and Windows.

### First dry run on GitHub (orchestrator, 2026-11-30)

- Run 46572583853 (`release.yml`, manual) passed all jobs. It made no release. `release-files` has 16 files, and `SHA256SUMS` is correct.
- Fixes before the green run:
  - GitHub removed the `macos-14` runners. The workflows use `macos-15`.
  - Rust 1.100 puts test programs under `target/debug/build`. The tests now search the parent directories for `examples/fake_pi`.
  - The Windows executor zip step gave Git Bash paths to PowerShell. It now uses `cygpath -w` and `pwsh` (Windows PowerShell 5.1 writes backslashes in zip entry names).
  - Two CI-only test failures: bracketed paste codes from bash 5.2, and an early `TerminalExited` in the test sync helper.
- The macOS arm64 executor from the run starts and shows `perry-executor 0.0.1`.

### Tag v0.0.1 (orchestrator, 2026-11-30)

- Run 46589287524 on the tag. In attempt 1, `images / build server arm64` failed: the Zig build of `libghostty-vt` (wasm, in `ui/web/build-web.sh`) crashed with a segfault at `0xaaaaaaaaaaaaaaaa`. Attempt 2 (failed jobs only) passed.
- The images have `linux/amd64` and `linux/arm64`, with the tags `0.0.1`, `0.0` and `latest`. The draft release has 16 files.
- The user published the release as a pre-release, so `pages.yml` skipped it. A manual run with `tag=v0.0.1` (run 46595100144) deployed the client. The page loads in Chrome in hosted mode, and the service worker is registered.

## Follow-ups

- Add a real screenshot to the README (`docs/images/`).
- Add a smoke test job in `release.yml` that unpacks the deploy archive and runs `setup.sh --check`, and runs `perry-executor --version` from each executor archive on its OS.
- Pin the actions by commit SHA (now by major version tag).
- A `release` job that makes the Pages deploy part of `release.yml` is not needed. Check after the first release whether a user who publishes a draft always starts `pages.yml` (it must, because a person publishes).
- Code signing and notarization (design-v7 section 10).
- A `scripts/release/all.sh` for a full local dry run on a Mac.
- The Zig build of `libghostty-vt` can crash at random in the arm64 server image build. Find the cause, or retry the web build step once.
