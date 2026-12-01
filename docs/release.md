# Release guide

This page is for the maintainer. It explains how to make a Perry release. The plan of the first release is in [design-v7.md](design-v7.md).

One tag push builds all assets, pushes the images and makes a **draft** release. You check the draft and publish it by hand. The publish deploys the hosted client to GitHub Pages.

## The workflows

| File | Runs on | What it does |
|---|---|---|
| `.github/workflows/ci.yml` | A pull request, a push to `main` | Runs `scripts/check-all.sh` on Linux. It runs the checks once more when only known flaky tests failed. |
| `.github/workflows/release.yml` | A tag `v*`, or a manual run | Checks the version. Calls `images.yml`, `desktop.yml`, `executor.yml` and `web.yml`. Makes the deploy archive and `SHA256SUMS`. Makes the draft release. |
| `.github/workflows/pages.yml` | A published release, or a manual run | Takes `perry-web-<version>.tar.gz` of the release, checks its checksum and deploys it to GitHub Pages. |
| `images.yml`, `desktop.yml`, `executor.yml`, `web.yml` | Called by `release.yml`, or a manual run | Build one group of assets. |

The build logic is in `scripts/release/`. The workflows call the scripts. `README.md` ("Build from source") lists the commands.

## One-time setup in GitHub

Do these steps once, before the first release.

1. **Pages.** Open Settings > Pages. Set "Source" to "GitHub Actions".
2. **Pages environment.** Open Settings > Environments > `github-pages` (GitHub makes it at the first deploy, or you can make it now). Under "Deployment branches and tags", add the tag rule `v*` and the branch rule `main`. A deploy that starts from a release runs on a tag, and a manual run runs on a branch. GitHub refuses a deploy from a ref that no rule allows.
3. **Workflow permissions.** Open Settings > Actions > General > "Workflow permissions". Select "Read repository contents and packages permissions". The workflows ask for the extra rights they need (`packages: write` for the images, `contents: write` for the draft, `pages: write` for Pages).
4. **Actions.** Check that Actions are enabled and that the workflows may run (Settings > Actions > General).
5. **Images.** The first push of an image makes a *private* package. After the first release, open each package (`perry-server`, `perry-workspace`, `perry-executor`) on the profile page of the owner > Packages. Open "Package settings". Set the visibility to "Public". Check that the package is linked to the repository `ssttevee/perry-agent` (the image label `org.opencontainers.image.source` does this). Check that "Manage Actions access" lets this repository write. A user can pull a public package without a login. Test it with `docker logout ghcr.io` and `docker pull ghcr.io/ssttevee/perry-workspace:<version>`.

## Make a release

1. **Pick the version.** Change `version` in `[workspace.package]` of the root `Cargo.toml` and of `ui/Cargo.toml` (both must be equal). Run `cargo update --workspace` in the root and in `ui/` to update the lock files. Also check the version in the install commands in the docs, which show `v0.0.1` as an example.
2. **Update `CHANGELOG.md`.** Add a section with the heading `## [x.y.z] - YYYY-MM-DD`. The workflow uses the text under this heading as the release notes, and it fails when the section is empty or missing.
3. **Check the code.** Run `GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true scripts/check-all.sh` (the variables are only for a machine with an SSH rewrite of GitHub URLs). Merge the change into `main` and wait for `ci.yml`.
4. **Optional: dry run.** Open Actions > release > "Run workflow" on `main`. This builds all assets, does not push images and does not make a release. It uploads the files as the artifact `release-files`. Use it before the first release, and when you change a workflow.
5. **Tag.** Run these commands on the commit in `main`:

   ```sh
   git tag -a v0.0.1 -m "Perry 0.0.1"
   git push origin v0.0.1
   ```

   The workflow `release.yml` starts. A tag that does not equal the Cargo version stops the workflow in the first job. A tag with a `-` (for example `v0.1.0-rc.1`) makes a pre-release, with no short image tags and no `latest`.
6. **Wait.** The Rust, Zig and wasm builds need about 30 to 60 minutes. The `draft` job is the last job.
7. **Check the draft.** Open the draft release in GitHub. Check these items:
   - It has 15 files and `SHA256SUMS` (the list is in `design-v7.md` section 4).
   - The notes are the text of `CHANGELOG.md`.
   - The images exist: `docker buildx imagetools inspect ghcr.io/ssttevee/perry-server:0.0.1` shows `linux/amd64` and `linux/arm64`. Do the same for `perry-workspace` and `perry-executor`.
   - Download a file and check it against `SHA256SUMS`.
   - Test the files that a CI run cannot test: start the stack from `perry-deploy-<version>.tar.gz`, start the desktop app, and install an executor with `install-executor.sh`. See the logs of WI-103 to WI-105 for the manual checks.
8. **Publish.** Click "Publish release". This starts `pages.yml`. Check that the run is green, and open <https://ssttevee.github.io/perry-agent/>.
9. **Make the images public** (the first release only). See "One-time setup", step 5.

## If a step fails

- **A build job fails.** Fix the cause. Delete the tag (`git push --delete origin v0.0.1` and `git tag -d v0.0.1`) only when no release and no image of this version exists yet. Make the tag again on the fixed commit. Re-run only the failed jobs when the cause is the machine (Actions > the run > "Re-run failed jobs").
- **The images were pushed, and a later job failed.** The image tags `<version>`, `<major>.<minor>` and `latest` are in the registry. Delete the tags in the package settings before you push the version again, or use a new version. Do not move a tag of a published image.
- **The draft job fails after it made the release.** `gh release create` fails when the release exists. Delete the draft in GitHub, then re-run the `draft` job.
- **Pages fails.** Check the setup steps 1 and 2. Then run Actions > pages > "Run workflow". Give the tag, or leave the field empty to use the latest published release.
- **Pages was skipped.** The release is marked as a pre-release, and `pages.yml` skips pre-releases. Run Actions > pages > "Run workflow" with the tag to deploy it anyway.
- **A flaky test fails in `ci.yml`.** The job runs the checks once more. The job summary lists the tests. If another test fails, or the second run fails, fix the code.

## Files of the release

`SHA256SUMS` has one line for each file, with the format `<sha256>  <file name>`. The install scripts (`install-executor.sh` and `install-executor.ps1`) read it. Each script has the version of the release written into it by `scripts/release/executor.sh --installers`.

## Dev builds are not releases

`scripts/dev/images.sh` builds the images for the dev workspace. Its tags are `dev-<sha>` and `dev-<sha>-dirty`. It pushes them to the local dev registry only (`PERRY_DEV_REGISTRY`, see `deploy/README.md`, section 1b). It never pushes to `ghcr.io`, and it makes no `latest` tag and no version tag. The build id of such a binary is `<version>+<git sha>` or `<version>+<git sha>.dirty`. A release has a version and a tag, and only `scripts/release/images.sh` and the workflows make it.

## Rules

- No workflow signs a file. See the README for how a user opens an unsigned app.
- Do not edit a published release asset. Make a new version.
- Pages always shows the last release that was published or deployed by hand. A pre-release does not deploy to Pages.
