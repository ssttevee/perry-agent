#!/usr/bin/env bash
# Print the release notes of one version from CHANGELOG.md.
#
#   scripts/release/changelog-notes.sh <version> [changelog]
#
# The script prints the text under the heading "## [<version>]" (or "## <version>") up to the
# next "## " heading. It fails when the section is missing or has no text.
set -euo pipefail

version=${1:?usage: changelog-notes.sh <version> [changelog]}
root=$(cd "$(dirname "$0")/../.." && pwd)
file=${2:-$root/CHANGELOG.md}

notes=$(awk -v v="$version" '
  /^## / {
    if (on) exit
    h = $2
    gsub(/^\[|\]$/, "", h)
    if (h == v) { on = 1; next }
  }
  on { print }
' "$file")

# Remove the empty lines at the start and at the end.
notes=$(printf '%s\n' "$notes" | sed -e '/./,$!d' | sed -e :a -e '/^\n*$/{$d;N;ba' -e '}')
if [ -z "$notes" ]; then
  echo "changelog-notes: no text for version $version in $file" >&2
  exit 1
fi
printf '%s\n' "$notes"
