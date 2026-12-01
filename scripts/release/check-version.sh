#!/usr/bin/env bash
# Check that a release tag matches the Cargo versions, and print the version.
#
#   scripts/release/check-version.sh [tag]
#
# With a tag (for example v0.0.1), the script fails unless the version of the root workspace
# and the version of the ui/ workspace both equal the tag without the "v". Without a tag, it
# fails unless the two versions are equal. The version goes to the standard output.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)

workspace_version() {
  sed -n '/^\[workspace.package\]/,/^\[/{s/^version = "\(.*\)"/\1/p;}' "$1" | head -n1
}

root_version=$(workspace_version "$root/Cargo.toml")
ui_version=$(workspace_version "$root/ui/Cargo.toml")

if [ -z "$root_version" ] || [ -z "$ui_version" ]; then
  echo "check-version: cannot read a workspace version (root: '$root_version', ui: '$ui_version')" >&2
  exit 1
fi
if [ "$root_version" != "$ui_version" ]; then
  echo "check-version: the root workspace has version $root_version, but ui/ has $ui_version" >&2
  exit 1
fi
if [ $# -ge 1 ]; then
  tag=$1
  case "$tag" in
    v[0-9]*) ;;
    *)
      echo "check-version: the tag '$tag' must look like v1.2.3" >&2
      exit 1
      ;;
  esac
  if [ "${tag#v}" != "$root_version" ]; then
    echo "check-version: the tag is $tag, but the Cargo version is $root_version" >&2
    exit 1
  fi
fi
printf '%s\n' "$root_version"
