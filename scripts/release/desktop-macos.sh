#!/usr/bin/env bash
# Build the macOS desktop package: Perry.app (ad-hoc signed) in a .dmg.
#
#   scripts/release/desktop-macos.sh [--target aarch64-apple-darwin|x86_64-apple-darwin] [--skip-build]
#
# The default target is the architecture of this Mac. The output is
# dist/perry-desktop-<version>-macos-<arm64|x86_64>.dmg (PERRY_DIST_DIR changes the directory).
# The app is not notarized. The user must allow it at the first start (see the README).
#
# The release app has no wrapper script, no extra CA file and no environment settings.
# It keeps its tokens in the login keychain and writes its log to
# ~/Library/Application Support/dev.perry.Perry/desktop.log.
#
# --skip-build uses a release binary that exists already (for a repeat of the packaging).
set -euo pipefail

[ "$(uname -s)" = "Darwin" ] || { echo "desktop-macos: macOS only" >&2; exit 1; }
# shellcheck source=desktop-common.sh
. "$(dirname "$0")/desktop-common.sh"

target=""
build=1
while [ $# -gt 0 ]; do
  case "$1" in
    --target) target=${2:?--target needs a value}; shift 2 ;;
    --skip-build) build=0; shift ;;
    -h | --help) sed -n '2,13p' "$0"; exit 0 ;;
    *) echo "desktop-macos: unknown argument: $1" >&2; exit 2 ;;
  esac
done
if [ -z "$target" ]; then
  case "$(uname -m)" in
    arm64) target=aarch64-apple-darwin ;;
    x86_64) target=x86_64-apple-darwin ;;
    *) echo "desktop-macos: unknown architecture $(uname -m)" >&2; exit 1 ;;
  esac
fi
case "$target" in
  aarch64-apple-darwin) arch=arm64; lipo_arch=arm64 ;;
  x86_64-apple-darwin) arch=x86_64; lipo_arch=x86_64 ;;
  *) echo "desktop-macos: unsupported target $target" >&2; exit 2 ;;
esac

version=$(desktop_version)
[ -n "$version" ] || { echo "desktop-macos: cannot read the version" >&2; exit 1; }
dist=$(desktop_dist)
name="perry-desktop-$version-macos-$arch"

# Set the deployment target. The app runs on macOS 13 and newer.
export MACOSX_DEPLOYMENT_TARGET=13.0

if [ "$build" = 1 ]; then
  echo "desktop-macos: build perry-desktop $version for $target"
  desktop_build "$target"
fi
bin="$(desktop_bin_dir "$target")/perry-desktop"
[ -x "$bin" ] || { echo "desktop-macos: $bin is missing" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app="$work/stage/Perry.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/perry-desktop"
cp "$desktop_root/assets/icon/perry.icns" "$app/Contents/Resources/perry.icns"
cp "$desktop_root/LICENSE-MIT" "$desktop_root/LICENSE-APACHE" "$app/Contents/Resources/"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.perry.desktop</string>
<key>CFBundleName</key><string>Perry</string>
<key>CFBundleDisplayName</key><string>Perry</string>
<key>CFBundleExecutable</key><string>perry-desktop</string>
<key>CFBundleIconFile</key><string>perry</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSPrincipalClass</key><string>NSApplication</string>
<key>NSHumanReadableCopyright</key><string>MIT OR Apache-2.0</string>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"

# A release bundle must not have a local CA or a launch wrapper.
if [ -e "$app/Contents/Resources/ca.crt" ] || [ -e "$app/Contents/MacOS/launch" ]; then
  echo "desktop-macos: the bundle has a dev file" >&2
  exit 1
fi

# Ad-hoc signature: the app runs on Apple silicon after the user allows it.
codesign --force --sign - --timestamp=none --identifier dev.perry.desktop "$app"
codesign --verify --strict --verbose=2 "$app"

# The binary must have the architecture of the target.
if ! lipo -archs "$app/Contents/MacOS/perry-desktop" | grep -qw "$lipo_arch"; then
  echo "desktop-macos: the binary is not $lipo_arch" >&2
  exit 1
fi

# The disk image: the app and a link to /Applications.
ln -s /Applications "$work/stage/Applications"
cat > "$work/stage/README.txt" <<README
Perry desktop $version for macOS ($arch)

1. Drag Perry.app to the Applications folder.
2. The app is not notarized. At the first start macOS can say that it cannot check the app.
   Click "Done", then open System Settings > Privacy & Security and click "Open Anyway"
   (or right-click Perry.app and choose Open, on older macOS versions).
3. Perry keeps its sign-in tokens in your login keychain. Click "Always Allow" when asked.

Log: ~/Library/Application Support/dev.perry.Perry/desktop.log
README
dmg="$dist/$name.dmg"
rm -f "$dmg"
hdiutil create -volname "Perry $version" -srcfolder "$work/stage" -fs HFS+ -format UDZO -ov "$dmg" >/dev/null
echo "desktop-macos: made $dmg"
