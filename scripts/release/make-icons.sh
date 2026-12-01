#!/usr/bin/env bash
# Make the icon files in assets/icon/ from the SVG sources.
#
# The outputs are in git, so a release build does not need this script. Run it
# again after a change of perry.svg or perry-maskable.svg.
#
# Tools: rsvg-convert (librsvg), ImageMagick (`magick`) for the .ico, and on macOS
# `iconutil` for the .icns. Without `iconutil` the script keeps the old .icns.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
dir="$root/assets/icon"
cd "$dir"

command -v rsvg-convert >/dev/null || { echo "make-icons: rsvg-convert is missing" >&2; exit 1; }
command -v magick >/dev/null || { echo "make-icons: ImageMagick (magick) is missing" >&2; exit 1; }

mkdir -p png
for size in 16 24 32 48 64 128 180 192 256 512 1024; do
  rsvg-convert -w "$size" -h "$size" perry.svg -o "png/perry-$size.png"
done
for size in 192 512; do
  rsvg-convert -w "$size" -h "$size" perry-maskable.svg -o "png/perry-maskable-$size.png"
done

# Windows icon: PNG-compressed frames, 16 to 256 px.
magick png/perry-16.png png/perry-24.png png/perry-32.png png/perry-48.png \
  png/perry-64.png png/perry-128.png png/perry-256.png perry.ico

# macOS icon.
if command -v iconutil >/dev/null; then
  set_dir=$(mktemp -d)/perry.iconset
  mkdir -p "$set_dir"
  for base in 16 32 128 256 512; do
    rsvg-convert -w "$base" -h "$base" perry.svg -o "$set_dir/icon_${base}x${base}.png"
    rsvg-convert -w "$((base * 2))" -h "$((base * 2))" perry.svg -o "$set_dir/icon_${base}x${base}@2x.png"
  done
  iconutil -c icns "$set_dir" -o perry.icns
  rm -rf "$(dirname "$set_dir")"
else
  echo "make-icons: iconutil is missing, so perry.icns is not made" >&2
fi
echo "make-icons: done"
