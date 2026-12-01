#!/usr/bin/env bash
# Build the Perry OCI images with docker buildx (WI-102).
#
# Usage: scripts/release/images.sh [options]
#   --image NAME       server, workspace or executor. Repeat it for more. Default: all three.
#   --version X.Y.Z    The image version. Default: the workspace version of Cargo.toml.
#   --platform P       linux/amd64 or linux/arm64. Default: the platform of this host.
#                      With --push, you can give a comma list (for example both).
#   --registry PREFIX  The image name prefix. Default: ghcr.io/ssttevee
#   --load             Load the image into the local Docker (default). One platform only.
#   --push             Push the image to the registry. The tags are <version>, <major>.<minor>
#                      and latest. The platform list can have more than one platform.
#   --digest-file DIR  With --push: push by digest only (no tag) and write the digest of each
#                      image to DIR/<image>-<arch>. CI uses this. Then see --merge.
#   --merge DIR        Needs <image>-amd64 and <image>-arm64 in DIR. Make the manifest list for each image from the digest files in DIR
#                      and push the tags. It builds nothing.
#   --tag-suffix S     Add S to the local tag of --load (for example "-test"). Default: none.
#   --cache-from/--cache-to SPEC  Pass a BuildKit cache setting on to buildx.
#   --cache-suffix S   The CACHE_SUFFIX build argument. Default: main.
#   --dry-run          Print the commands. Run nothing.
#
# Local tags with --load: <registry>/<image>:<version>. They never use the tags
# perry-server:dev, perry-workspace:dev or perry-executor:dev.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

images=()
version=""
platform=""
registry="ghcr.io/ssttevee"
mode="load"
digest_dir=""
merge_dir=""
tag_suffix=""
cache_from=""
cache_to=""
cache_suffix="main"
dry_run=0

die() { echo "images.sh: $*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --image) images+=("${2:?}"); shift 2 ;;
    --version) version="${2:?}"; shift 2 ;;
    --platform) platform="${2:?}"; shift 2 ;;
    --registry) registry="${2:?}"; shift 2 ;;
    --load) mode="load"; shift ;;
    --push) mode="push"; shift ;;
    --digest-file) digest_dir="${2:?}"; shift 2 ;;
    --merge) merge_dir="${2:?}"; shift 2 ;;
    --tag-suffix) tag_suffix="${2:?}"; shift 2 ;;
    --cache-from) cache_from="${2:?}"; shift 2 ;;
    --cache-to) cache_to="${2:?}"; shift 2 ;;
    --cache-suffix) cache_suffix="${2:?}"; shift 2 ;;
    --dry-run) dry_run=1; shift ;;
    -h|--help) sed -n '2,/^set -/p' "$0" | sed '$d'; exit 0 ;;
    *) die "unknown option: $1" ;;
  esac
done

run() {
  echo "+ $*" >&2
  if [ "$dry_run" -eq 0 ]; then "$@"; fi
}

if [ -z "$version" ]; then
  version="$(sed -n '/^\[workspace.package\]/,/^\[/{s/^version *= *"\(.*\)"/\1/p;}' Cargo.toml | head -n1)"
fi
[ -n "$version" ] || die "cannot find the version. Use --version."
version="${version#v}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || die "bad version: $version (build metadata with + is not a valid Docker tag)"
major_minor="${version%%.*}.$(echo "$version" | cut -d. -f2)"
# A pre-release version (for example 0.1.0-rc.1) gets no short tag and no latest tag.
prerelease=0
case "$version" in *-*) prerelease=1 ;; esac

if [ ${#images[@]} -eq 0 ]; then images=(server workspace executor); fi
for i in "${images[@]}"; do
  case "$i" in server|workspace|executor) ;; *) die "unknown image: $i" ;; esac
done

# The directory of the Dockerfile. The workspace image is built from docker/runner.
context_dir() {
  case "$1" in workspace) echo runner ;; *) echo "$1" ;; esac
}

tags_for() { # print the tag list for an image
  local name="$1"
  echo "$registry/perry-$name:$version"
  if [ "$prerelease" -eq 0 ]; then
    echo "$registry/perry-$name:$major_minor"
    echo "$registry/perry-$name:latest"
  fi
}

# ---- Merge mode: join the pushed digests into one manifest list ----
if [ -n "$merge_dir" ]; then
  for i in "${images[@]}"; do
    refs=()
    for a in amd64 arm64; do
      [ -s "$merge_dir/$i-$a" ] || die "missing digest file $merge_dir/$i-$a"
      refs+=("$registry/perry-$i@$(cat "$merge_dir/$i-$a")")
    done
    targs=()
    while IFS= read -r t; do targs+=(-t "$t"); done < <(tags_for "$i")
    run docker buildx imagetools create "${targs[@]}" "${refs[@]}"
  done
  exit 0
fi

# ---- Build mode ----
if [ -z "$platform" ]; then
  case "$(uname -m)" in
    arm64|aarch64) platform="linux/arm64" ;;
    *) platform="linux/amd64" ;;
  esac
fi
if [ "$mode" = "load" ] && [[ "$platform" == *,* ]]; then
  die "--load works with one platform only. Use --push for more."
fi
if [ -n "$digest_dir" ] && [ "$mode" != "push" ]; then
  die "--digest-file needs --push"
fi
if [ -n "$digest_dir" ] && [[ "$platform" == *,* ]]; then
  die "--digest-file needs one platform"
fi

revision="$(git rev-parse HEAD 2>/dev/null || echo unknown)"
created="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
arch="${platform#linux/}"

for i in "${images[@]}"; do
  args=(docker buildx build
    --file "docker/$(context_dir "$i")/Dockerfile"
    --platform "$platform"
    --build-arg "VERSION=$version"
    --build-arg "REVISION=$revision"
    --build-arg "CREATED=$created"
    --build-arg "CACHE_SUFFIX=$cache_suffix")
  [ -n "$cache_from" ] && args+=(--cache-from "$cache_from")
  [ -n "$cache_to" ] && args+=(--cache-to "$cache_to")
  if [ "$mode" = "load" ]; then
    args+=(--load -t "$registry/perry-$i:$version$tag_suffix")
  elif [ -n "$digest_dir" ]; then
    mkdir -p "$digest_dir"
    meta="$(mktemp)"
    args+=(--output "type=image,name=$registry/perry-$i,push-by-digest=true,name-canonical=true,push=true"
      --metadata-file "$meta")
  else
    while IFS= read -r t; do args+=(-t "$t"); done < <(tags_for "$i")
    args+=(--push)
  fi
  args+=(.)
  run "${args[@]}"
  if [ -n "$digest_dir" ] && [ "$dry_run" -eq 0 ]; then
    sed -n 's/.*"containerimage.digest": *"\([^"]*\)".*/\1/p' "$meta" | head -n1 > "$digest_dir/$i-$arch"
    [ -s "$digest_dir/$i-$arch" ] || die "no digest in the build metadata of $i"
    rm -f "$meta"
  fi
done
