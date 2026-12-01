#!/usr/bin/env bash
# Build the web client and make the archive perry-web-<version>.tar.gz.
#
#   scripts/release/web.sh [version] [output-directory]
#
# The version defaults to the workspace version in the root Cargo.toml. The output directory
# defaults to dist/. The archive has one top directory, perry-web-<version>/. Its files are the
# release build of ui/web (index.html, the hashed JS and wasm files, the manifest, the service
# worker and the icons). A server can serve the directory (`[web] dir`) and a static host can
# serve it under any path prefix (GitHub Pages). The archive is the same on each run when the
# build is the same (sorted files, fixed time stamps, no owner).
#
# Environment variables:
#   SKIP_BUILD=1            use the existing ui/web/dist and do not build.
#   PERRY_GIT_WORKAROUND=1  see ui/web/build-web.sh.
#   WASM_OPT=0              see ui/web/build-web.sh.
#
# The build needs Zig 0.17 (see ui/README.md).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)}"
OUT="${2:-$ROOT/dist}"

case "$VERSION" in
    ""|*[!0-9A-Za-z.+-]*) echo "web: bad version: '$VERSION'" >&2; exit 2;;
esac

if [ "${SKIP_BUILD:-0}" != 1 ]; then
    "$ROOT/ui/web/build-web.sh" release
fi
DIST="$ROOT/ui/web/dist"
for f in index.html manifest.webmanifest sw.js; do
    [ -f "$DIST/$f" ] || { echo "web: $DIST/$f is missing: build the web client first" >&2; exit 1; }
done

NAME="perry-web-$VERSION"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/$NAME" "$OUT"
OUT="$(cd "$OUT" && pwd)"

tar -C "$DIST" --exclude='.DS_Store' -cf - . | tar -C "$STAGE/$NAME" -xf -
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
