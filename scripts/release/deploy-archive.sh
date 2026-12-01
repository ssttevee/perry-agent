#!/usr/bin/env bash
# Make the deploy archive perry-deploy-<version>.tar.gz from deploy/.
#
#   scripts/release/deploy-archive.sh [version] [output-directory]
#
# The version defaults to the workspace version in the root Cargo.toml. The output directory
# defaults to dist/. The archive has one top directory, perry-deploy-<version>/. It has the
# compose stack and the scripts. It does not have e2e files, compose.build.yaml (the
# Dockerfiles are not in the archive), or generated files. The file VERSION in the archive
# sets PERRY_VERSION for deploy/setup.sh. The archive is the same on each run (sorted files,
# fixed time stamps, no owner).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)}"
OUT="${2:-$ROOT/dist}"

case "$VERSION" in
    ""|*[!0-9A-Za-z.+-]*) echo "deploy-archive: bad version: '$VERSION'" >&2; exit 2;;
esac

NAME="perry-deploy-$VERSION"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/$NAME" "$OUT"
OUT="$(cd "$OUT" && pwd)"

# Copy deploy/ without the test files and the generated files.
tar -C "$ROOT/deploy" \
    --exclude='./e2e' --exclude='./e2e.sh' --exclude='./.generated' --exclude='./.e2e-*' \
    --exclude='./compose.build.yaml' --exclude='./VERSION' --exclude='.DS_Store' \
    -cf - . | tar -C "$STAGE/$NAME" -xf -
printf '%s\n' "$VERSION" > "$STAGE/$NAME/VERSION"

# Fixed time stamps, so that the same input gives the same archive.
find "$STAGE/$NAME" -exec touch -t 202001010000 {} +
(
    cd "$STAGE"
    find "$NAME" -print | LC_ALL=C sort > files.txt
    if tar --version 2>/dev/null | grep -q 'GNU tar'; then
        tar --no-recursion --owner=0 --group=0 --numeric-owner -T files.txt -cf -
    else
        # bsdtar (macOS)
        tar --no-recursion --uid 0 --gid 0 -T files.txt -cf -
    fi | gzip -n -9 > "$OUT/$NAME.tar.gz"
)
echo "$OUT/$NAME.tar.gz"
