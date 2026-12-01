#!/usr/bin/env bash
# Keep the newest dev tags of each image in the dev registry, then run the garbage
# collection of the registry (design-v8 section 5, WI-113).
#
# Usage: scripts/dev/registry-gc.sh [options]
#   --keep N            Keep the N newest `dev-*` tags of each image. Default: 5.
#   --registry HOST     host:port of the registry. Default: $PERRY_DEV_REGISTRY, else
#                       localhost:5050.
#   --container NAME    The registry container. The script runs `registry garbage-collect`
#                       in it with `docker exec`. Default: the container with the compose
#                       service label `registry` (the project of $PERRY_PROJECT, or perry).
#   --no-gc             Delete the tags only. Do not run the garbage collection.
#   --dry-run           Print what the script would delete. Delete nothing.
#
# The age of a tag is the `created` time of its image config. A tag without that time is
# kept. Tags that do not start with `dev-` are never deleted. The registry deletes a
# manifest, not a tag: when an old tag and a kept tag (or a tag without the prefix) have the
# same manifest, the script keeps both.
#
# The garbage collection needs a docker that can reach the registry container: run the
# script on the host, not in a workspace container (it has its own docker). In a workspace
# container, the script deletes the tags and prints the command to run on the host. Do not
# push while the garbage collection runs.
# The registry needs REGISTRY_STORAGE_DELETE_ENABLED=true. deploy/compose.yaml sets it.
set -euo pipefail

keep=5 registry="${PERRY_DEV_REGISTRY:-localhost:5050}" container="" do_gc=1 dry_run=0
die() { echo "registry-gc.sh: $*" >&2; exit 1; }
log() { echo "registry-gc.sh: $*" >&2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --keep) keep="${2:?}"; shift 2 ;;
    --registry) registry="${2:?}"; shift 2 ;;
    --container) container="${2:?}"; shift 2 ;;
    --no-gc) do_gc=0; shift ;;
    --dry-run) dry_run=1; shift ;;
    -h|--help) sed -n '2,/^set -/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown option: $1 (try --help)" ;;
  esac
done
[[ "$keep" =~ ^[0-9]+$ ]] && [ "$keep" -ge 1 ] || die "--keep needs a number of 1 or more"
command -v curl >/dev/null || die "curl is not installed"
command -v jq >/dev/null || die "jq is not installed"

base="http://$registry"
ACCEPT='application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json'
api() { curl -fsS --max-time 30 "$@"; }

# Print all repositories (the catalog is paged).
repositories() {
  local url="$base/v2/_catalog?n=100" headers body next
  while [ -n "$url" ]; do
    headers="$(mktemp)"
    body="$(api -D "$headers" "$url")" || { rm -f "$headers"; return 1; }
    jq -r '.repositories[]?' <<<"$body"
    next="$(tr -d '\r' < "$headers" | sed -n 's/^[Ll]ink: <\([^>]*\)>.*/\1/p' | head -n1)"
    rm -f "$headers"
    case "$next" in "") url="" ;; /*) url="$base$next" ;; *) url="$next" ;; esac
  done
}

# Print all tags of a repository (paged).
tags_of() {
  local url="$base/v2/$1/tags/list?n=100" headers body next
  while [ -n "$url" ]; do
    headers="$(mktemp)"
    body="$(api -D "$headers" "$url")" || { rm -f "$headers"; return 1; }
    jq -r '.tags[]?' <<<"$body"
    next="$(tr -d '\r' < "$headers" | sed -n 's/^[Ll]ink: <\([^>]*\)>.*/\1/p' | head -n1)"
    rm -f "$headers"
    case "$next" in "") url="" ;; /*) url="$base$next" ;; *) url="$next" ;; esac
  done
}

# manifest_digest REPO REF: the digest of the manifest of a tag.
manifest_digest() {
  api -I -H "Accept: $ACCEPT" "$base/v2/$1/manifests/$2" | tr -d '\r' \
    | sed -n 's/^[Dd]ocker-[Cc]ontent-[Dd]igest: *//p' | head -n1
}

# created REPO REF: the `created` time of the image of a tag. Empty when unknown.
created() {
  local repo="$1" ref="$2" m cfg child
  m="$(api -H "Accept: $ACCEPT" "$base/v2/$repo/manifests/$ref")" || return 0
  if [ "$(jq -r '.manifests // empty | length' <<<"$m")" != "" ]; then
    # An index: use the first image that is not an attestation.
    child="$(jq -r '[.manifests[] | select((.platform.os // "") != "unknown")][0].digest // empty' <<<"$m")"
    [ -n "$child" ] || return 0
    m="$(api -H "Accept: $ACCEPT" "$base/v2/$repo/manifests/$child")" || return 0
  fi
  cfg="$(jq -r '.config.digest // empty' <<<"$m")"
  [ -n "$cfg" ] || return 0
  api -L "$base/v2/$repo/blobs/$cfg" | jq -r '.created // empty'
}

api "$base/v2/" >/dev/null || die "cannot reach the registry at $base"

# Read the lists first. An error in a list must stop the script before it deletes anything.
repos="$(repositories)" || die "cannot list the repositories"
deleted=0
while IFS= read -r repo; do
  [ -n "$repo" ] || continue
  rows=()
  kept_unknown=()
  # The manifests of the tags that stay: tags without the prefix dev-, and (below) the
  # newest dev tags. A delete of a manifest also removes all tags that point to it.
  keep_digests=" "
  tags="$(tags_of "$repo")" || die "cannot list the tags of $repo"
  while IFS= read -r t; do
    case "$t" in
      dev-*) ;;
      *) keep_digests="$keep_digests$(manifest_digest "$repo" "$t") "; continue ;;
    esac
    c="$(created "$repo" "$t" || true)"
    if [ -z "$c" ]; then kept_unknown+=("$t"); else rows+=("$c $t"); fi
  done <<<"$tags"
  [ ${#kept_unknown[@]} -gt 0 ] && log "$repo: keep ${kept_unknown[*]} (no created time)"
  [ ${#rows[@]} -gt "$keep" ] || continue
  # Newest first. The tag name breaks a tie, so the order is stable.
  sorted=()
  while IFS= read -r r; do sorted+=("$r"); done < <(printf '%s\n' "${rows[@]}" | sort -r)
  for r in "${sorted[@]:0:$keep}"; do
    keep_digests="$keep_digests$(manifest_digest "$repo" "${r#* }") "
  done
  for r in "${sorted[@]:$keep}"; do
    t="${r#* }"
    d="$(manifest_digest "$repo" "$t")"
    [ -n "$d" ] || { log "$repo:$t: no digest, skip"; continue; }
    case "$keep_digests" in *" $d "*) log "$repo:$t: same image as a kept tag, skip"; continue ;; esac
    if [ "$dry_run" -eq 1 ]; then
      log "would delete $repo:$t ($d)"
    else
      api -X DELETE "$base/v2/$repo/manifests/$d" >/dev/null \
        || die "cannot delete $repo:$t. Does the registry have REGISTRY_STORAGE_DELETE_ENABLED=true?"
      log "deleted $repo:$t"
      deleted=$((deleted + 1))
    fi
  done
done <<<"$repos"

[ "$dry_run" -eq 1 ] && { log "dry run: nothing deleted"; exit 0; }
log "deleted $deleted tag(s)"
[ "$do_gc" -eq 1 ] || exit 0

# ---- Garbage collection ----
if [ -z "$container" ] && command -v docker >/dev/null 2>&1; then
  container="$(docker ps -q --filter "label=com.docker.compose.service=registry" \
    --filter "label=com.docker.compose.project=${PERRY_PROJECT:-perry}" 2>/dev/null | head -n1 || true)"
fi
if [ -n "$container" ] && docker inspect "$container" >/dev/null 2>&1; then
  log "garbage collection in the container $container"
  docker exec "$container" registry garbage-collect --delete-untagged /etc/distribution/config.yml
else
  log "no registry container found for this docker. Run the garbage collection on the host:"
  log "  docker exec <registry container> registry garbage-collect --delete-untagged /etc/distribution/config.yml"
fi
