#!/usr/bin/env bash
# Build the Perry images in the dev workspace and push them to the local dev registry
# (design-v8 section 5, WI-113).
#
# Usage: scripts/dev/images.sh [options]
#   --push           Push the images to $PERRY_DEV_REGISTRY as <registry>/perry-<name>:<tag>.
#                    Without --push the images stay in the Docker of this workspace. The agent
#                    tool perry_load_images copies them into the Docker of the host (no
#                    registry). The script prints the next step at the end.
#   --tag TAG        The image tag. Default: dev-<short git sha>, with -dirty when the
#                    checkout has changes that are not committed.
#   --image NAME     server, workspace, workspace-dev or executor. Repeat it for more.
#                    Default: all four.
#   --dry-run        Print the commands. Run nothing.
#
# Environment:
#   PERRY_DEV_REGISTRY   host:port of the registry. Set by the server in a dev workspace
#                        (perry-registry:5000). Needed for --push.
#   PERRY_BUILDKIT_CACHE The directory of the BuildKit cache. Default: /ws/cache/buildkit
#
# The images are for the host architecture only. Each image gets the local tags
# perry-<name>:<tag> and perry-<name>:dev-latest, and the registry tag with --push.
# A dev build is not a release: scripts/release/images.sh makes the release images.
# (It checks for a release version and it pushes release tags, so this script does not
# call it.)
#
# Cache: the images server, workspace and executor use a buildx builder with the driver
# docker-container (name perry-dev). Its cache is in $PERRY_BUILDKIT_CACHE. The image
# workspace-dev starts from the local image perry-workspace:<tag>. A builder with the
# docker-container driver cannot read local images, so it uses the builder `default`.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

push=0 tag="" dry_run=0
images=()
CACHE_DIR="${PERRY_BUILDKIT_CACHE:-/ws/cache/buildkit}"
BUILDER="perry-dev"

die() { echo "images.sh: $*" >&2; exit 1; }
log() { echo "images.sh: $*" >&2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --push) push=1; shift ;;
    --tag) tag="${2:?}"; shift 2 ;;
    --image) images+=("${2:?}"); shift 2 ;;
    --dry-run) dry_run=1; shift ;;
    -h|--help) sed -n '2,/^set -/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown option: $1 (try --help)" ;;
  esac
done

if [ ${#images[@]} -eq 0 ]; then images=(server workspace workspace-dev executor); fi
for i in "${images[@]}"; do
  case "$i" in server|workspace|workspace-dev|executor) ;; *) die "unknown image: $i" ;; esac
done
# workspace-dev needs the workspace image of the same tag. Build it first.
ordered=()
for i in workspace server executor workspace-dev; do
  for j in "${images[@]}"; do [ "$i" = "$j" ] && ordered+=("$i") && break; done
done
images=("${ordered[@]}")

run() {
  echo "+ $*" >&2
  if [ "$dry_run" -eq 0 ]; then "$@"; fi
}

# ---- The git state: the tag and the build id ----
sha="nogit" dirty=0
if git -C "$ROOT" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  sha="$(git -C "$ROOT" rev-parse --short=12 HEAD)"
  [ -n "$(git -C "$ROOT" status --porcelain --untracked-files=normal)" ] && dirty=1
fi
if [ -z "$tag" ]; then
  tag="dev-${sha:0:7}"
  [ "$dirty" -eq 1 ] && tag="$tag-dirty"
fi
[[ "$tag" =~ ^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$ ]] || die "bad tag: $tag"
version="$(sed -n '/^\[workspace.package\]/,/^\[/{s/^version *= *"\(.*\)"/\1/p;}' Cargo.toml | head -n1)"
[ -n "$version" ] || die "cannot find the version in Cargo.toml"
# The same form as build/build_id.rs. .git is not in the build context, so the build gets it
# as a build argument.
build_id="$version+$sha"
[ "$dirty" -eq 1 ] && build_id="$build_id.dirty"

if [ "$push" -eq 1 ]; then
  registry="${PERRY_DEV_REGISTRY:-}"
  [ -n "$registry" ] || die "--push needs PERRY_DEV_REGISTRY (for example perry-registry:5000). Start the stack with the dev profile: deploy/setup.sh --dev"
fi

case "$(uname -m)" in
  arm64|aarch64) platform="linux/arm64" ;;
  *) platform="linux/amd64" ;;
esac
created="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
revision="$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo unknown)"

dockerfile_of() { case "$1" in workspace) echo docker/runner/Dockerfile ;; *) echo "docker/$1/Dockerfile" ;; esac; }

# The builder with the docker-container driver. Make it once.
ensure_builder() {
  if [ "$dry_run" -eq 1 ] || docker buildx inspect "$BUILDER" >/dev/null 2>&1; then return 0; fi
  run docker buildx create --name "$BUILDER" --driver docker-container >/dev/null
}

log "tag $tag, build id $build_id, platform $platform"
needs_builder=0
for i in "${images[@]}"; do [ "$i" != "workspace-dev" ] && needs_builder=1; done
[ "$needs_builder" -eq 1 ] && ensure_builder
mkdir -p "$CACHE_DIR" 2>/dev/null || log "warning: cannot make $CACHE_DIR; the cache is off"

for i in "${images[@]}"; do
  local_ref="perry-$i:$tag"
  args=(docker buildx build
    --file "$(dockerfile_of "$i")"
    --platform "$platform"
    --build-arg "VERSION=$version"
    --build-arg "REVISION=$revision"
    --build-arg "CREATED=$created"
    --build-arg "PERRY_BUILD_ID=$build_id"
    --load -t "$local_ref" -t "perry-$i:dev-latest")
  if [ "$i" = "workspace-dev" ]; then
    # The base is the workspace image that this run built (or an older one with the tag).
    args+=(--builder default --build-arg "BASE_IMAGE=perry-workspace:$tag")
  else
    args+=(--builder "$BUILDER")
    if [ -d "$CACHE_DIR" ]; then
      args+=(--cache-from "type=local,src=$CACHE_DIR/$i" --cache-to "type=local,dest=$CACHE_DIR/$i,mode=max")
    fi
  fi
  args+=(.)
  run "${args[@]}"
  if [ "$push" -eq 1 ]; then
    run docker tag "$local_ref" "$registry/perry-$i:$tag"
    run docker push "$registry/perry-$i:$tag"
  fi
done

log "built: ${images[*]} (tag $tag)"
if [ "$push" -eq 1 ]; then
  for i in "${images[@]}"; do log "pushed $registry/perry-$i:$tag"; done
  log "next step: call the tool perry_update with the tag $tag"
else
  # The names for perry_load_images. Do not use the tag dev-latest: it moves.
  names=()
  for i in "${images[@]}"; do names+=("\"perry-$i:$tag\""); done
  list="$(IFS=,; echo "${names[*]}")"
  log "next step, in the Perry agent:"
  log "  1. call the tool perry_load_images with images [${list//,/, }]"
  log "  2. call the tool perry_update with the tag \"perry-server:$tag\""
  have_server=0 have_workspace=0 have_executor=0
  for i in "${images[@]}"; do
    case "$i" in server) have_server=1 ;; workspace) have_workspace=1 ;; executor) have_executor=1 ;; esac
  done
  if [ "$have_server" -eq 0 ]; then
    log "note: you did not build the server image. Load a perry-server image with the tag $tag first."
  fi
  if [ "$have_workspace" -eq 0 ] || [ "$have_executor" -eq 0 ]; then
    log "note: perry_update needs perry-workspace:$tag and perry-executor:$tag in the Docker of the host. Build and load them too, or load images that have these names."
  fi
fi
