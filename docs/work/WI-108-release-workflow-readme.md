# WI-108: Release workflow, GitHub Pages and README

- Status: in-progress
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

## Follow-ups
