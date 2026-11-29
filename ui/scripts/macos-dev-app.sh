#!/usr/bin/env bash
# Make a macOS app bundle of the desktop app for manual and agent GUI checks.
#
# A bare `cargo run` binary is not an app for Launch Services. Tools that open or
# find apps by name or bundle id (Finder, `open -a`, computer-use agents) cannot
# use it. This script builds perry-desktop, puts it in a bundle, and registers the
# bundle with Launch Services.
#
# Usage (from any directory):
#   ui/scripts/macos-dev-app.sh [--release]
#
# Settings (environment variables). The script writes their values into the bundle,
# because an app that Launch Services opens does not get the shell environment.
#   PERRY_APP_DIR      Where to put the bundle. Default: ~/Applications.
#   PERRY_APP_NAME     Bundle name. Default: "Perry Dev".
#   PERRY_APP_ID       Bundle id. Default: dev.perry.desktop.dev.
#   PERRY_DATA_DIR     Data directory of the app. Default: ~/Library/Application Support/Perry Dev.
#   PERRY_CREDENTIALS  "memory" keeps tokens in memory. Default: memory.
#   SSL_CERT_FILE      Extra CA file (a private CA). Default: deploy/.generated/tls/ca.crt if it exists.
#                      The script copies it into the bundle.
#
# Open it:  open -a "Perry Dev"   (or by name in a computer-use tool)
# Log:      <data dir>/desktop.log
set -euo pipefail

[ "$(uname -s)" = "Darwin" ] || { echo "macos-dev-app: macOS only" >&2; exit 1; }

UI_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ROOT="$(cd "$UI_DIR/.." && pwd)"

PROFILE=debug
CARGO_FLAGS=()
if [ "${1:-}" = "--release" ]; then
    PROFILE=release
    CARGO_FLAGS=(--release)
fi

APP_DIR="${PERRY_APP_DIR:-$HOME/Applications}"
APP_NAME="${PERRY_APP_NAME:-Perry Dev}"
APP_ID="${PERRY_APP_ID:-dev.perry.desktop.dev}"
DATA_DIR="${PERRY_DATA_DIR:-$HOME/Library/Application Support/$APP_NAME}"
CREDENTIALS="${PERRY_CREDENTIALS:-memory}"
CA_FILE="${SSL_CERT_FILE:-}"
if [ -z "$CA_FILE" ] && [ -f "$ROOT/deploy/.generated/tls/ca.crt" ]; then
    CA_FILE="$ROOT/deploy/.generated/tls/ca.crt"
fi

echo "macos-dev-app: build perry-desktop ($PROFILE)"
(cd "$UI_DIR" && cargo build "${CARGO_FLAGS[@]}" -p perry-desktop)

APP="$APP_DIR/$APP_NAME.app"
# Stop a running copy first. A process whose bundle was replaced keeps running
# without a usable window, and GUI tools then cannot find it.
if pgrep -f "$APP/Contents/MacOS/perry-desktop" >/dev/null; then
    echo "macos-dev-app: stop the running copy of $APP_NAME"
    pkill -f "$APP/Contents/MacOS/perry-desktop" || true
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        pgrep -f "$APP/Contents/MacOS/perry-desktop" >/dev/null || break
        sleep 0.5
    done
fi
# Remove only a bundle that this script made (it has our marker file).
if [ -e "$APP" ]; then
    [ -f "$APP/Contents/Resources/perry-dev-app" ] \
        || { echo "macos-dev-app: $APP exists and is not a Perry dev bundle" >&2; exit 1; }
    rm -rf "$APP"
fi
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$DATA_DIR"
touch "$APP/Contents/Resources/perry-dev-app"
cp "$UI_DIR/target/$PROFILE/perry-desktop" "$APP/Contents/MacOS/perry-desktop"
# Copy the CA into the bundle. An app that Launch Services opens must not read
# from a protected folder such as ~/Documents: macOS then asks for access, and
# the open() call blocks the start until someone answers (again after each build).
if [ -n "$CA_FILE" ]; then
    cp "$CA_FILE" "$APP/Contents/Resources/ca.crt"
fi

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>$APP_ID</string>
<key>CFBundleName</key><string>$APP_NAME</string>
<key>CFBundleDisplayName</key><string>$APP_NAME</string>
<key>CFBundleExecutable</key><string>launch</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleVersion</key><string>0.1.0</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
EOF

q() { printf '%q' "$1"; }
{
    echo '#!/bin/sh'
    echo "# Made by ui/scripts/macos-dev-app.sh. Run the script again to change it."
    echo "export PERRY_DATA_DIR=$(q "$DATA_DIR")"
    [ "$CREDENTIALS" = "memory" ] && echo "export PERRY_CREDENTIALS=memory"
    [ -n "$CA_FILE" ] && echo "export SSL_CERT_FILE=\"\$(dirname \"\$0\")/../Resources/ca.crt\""
    echo "export RUST_LOG=\${RUST_LOG:-info}"
    echo "exec \"\$(dirname \"\$0\")/perry-desktop\" >>$(q "$DATA_DIR/desktop.log") 2>&1"
} > "$APP/Contents/MacOS/launch"
chmod +x "$APP/Contents/MacOS/launch"

LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
"$LSREGISTER" -f "$APP"

echo "macos-dev-app: made $APP ($APP_ID)"
echo "macos-dev-app: data dir $DATA_DIR"
[ -n "$CA_FILE" ] && echo "macos-dev-app: extra CA $CA_FILE (copied into the bundle)"
echo "macos-dev-app: open it with: open -a \"$APP_NAME\""
