#!/usr/bin/env bash
# Build the web app into ui/web/dist/. Use `./build-web.sh release` for a release build.
#
# The script installs wasm-bindgen-cli and wasm-opt into ui/web/.tools (never globally).
# The wasm-bindgen CLI version must match the wasm-bindgen crate version in ui/Cargo.lock.
#
# Settings by environment variable:
#   PERRY_GIT_WORKAROUND=1  ignore the global git config. Use it when ~/.gitconfig rewrites
#                           GitHub URLs to SSH and cargo cannot fetch Zed.
#   WASM_OPT=0              skip wasm-opt in a release build.
set -euo pipefail
cd "$(dirname "$0")"
web_dir=$PWD
ui_dir=$(cd .. && pwd)
tools=$web_dir/.tools
profile="${1:-debug}"
WASM_OPT_VERSION=0.133.0

if [ "${PERRY_GIT_WORKAROUND:-0}" = 1 ]; then
  export GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true
fi

bindgen_version=$(awk '/^name = "wasm-bindgen"$/ {getline; gsub(/[^0-9.]/, "", $0); print; exit}' "$ui_dir/Cargo.lock")
if [ -z "$bindgen_version" ]; then
  echo "cannot find wasm-bindgen in ui/Cargo.lock" >&2
  exit 1
fi

if [ "$("$tools/bin/wasm-bindgen" --version 2>/dev/null || true)" != "wasm-bindgen $bindgen_version" ]; then
  cargo install wasm-bindgen-cli --version "$bindgen_version" --locked --force --root "$tools"
fi
if [ "$profile" = release ] && [ "${WASM_OPT:-1}" = 1 ] && [ ! -x "$tools/bin/wasm-opt" ]; then
  cargo install wasm-opt --version "$WASM_OPT_VERSION" --locked --root "$tools"
fi

cd "$ui_dir"
if [ "$profile" = release ]; then
  cargo build -p perry-web --lib --target wasm32-unknown-unknown --release --locked
  wasm=target/wasm32-unknown-unknown/release/perry_web.wasm
else
  cargo build -p perry-web --lib --target wasm32-unknown-unknown --locked
  wasm=target/wasm32-unknown-unknown/debug/perry_web.wasm
fi

dist=$web_dir/dist
rm -rf "$dist"
mkdir -p "$dist"
"$tools/bin/wasm-bindgen" --target web --no-typescript --out-dir "$dist" "$wasm"
if [ "$profile" = release ] && [ "${WASM_OPT:-1}" = 1 ]; then
  # Do not use --all-features: it writes compact imports, and Chrome rejects the file.
  "$tools/bin/wasm-opt" -Oz --enable-bulk-memory --enable-sign-ext --enable-mutable-globals \
    --enable-nontrapping-float-to-int --enable-multivalue --enable-reference-types --enable-simd \
    -o "$dist/perry_web_bg.opt.wasm" "$dist/perry_web_bg.wasm"
  mv "$dist/perry_web_bg.opt.wasm" "$dist/perry_web_bg.wasm"
fi

# Content-hashed names: the server keeps such files for ever (`Cache-Control: immutable`).
# The name pattern is `<name>.<12 hex digits>.<extension>`. Keep it in line with
# `is_hashed_name` in crates/perry-server/src/web.rs. Only index.html keeps its name.
hash12() { shasum -a 256 "$1" | cut -c1-12; }
wasm_hash=$(hash12 "$dist/perry_web_bg.wasm")
mv "$dist/perry_web_bg.wasm" "$dist/perry_web_bg.$wasm_hash.wasm"
# The glue refers to the wasm only by the default name, and index.html passes the real URL.
# Hash the glue after the wasm, so the glue hash also covers any change in its own text.
js_hash=$(hash12 "$dist/perry_web.js")
mv "$dist/perry_web.js" "$dist/perry_web.$js_hash.js"
sed -e "s/__WASM__/perry_web_bg.$wasm_hash.wasm/g" -e "s/__JS__/perry_web.$js_hash.js/g" \
  "$web_dir/web/index.html" > "$dist/index.html"
if grep -q '__[A-Z]*__' "$dist/index.html"; then
  echo "index.html has an unreplaced placeholder" >&2
  exit 1
fi

# The PWA files (design-v7 section 8). The manifest, the icons and the worker have fixed names.
# Every URL in them is relative, so the bundle works under a path prefix.
cp "$web_dir/web/manifest.webmanifest" "$dist/manifest.webmanifest"
# The icons are the shared icon set of the project (assets/icon/).
icon_dir=$web_dir/../../assets/icon/png
mkdir -p "$dist/icons"
for icon in perry-180.png perry-192.png perry-512.png perry-maskable-512.png; do
  cp "$icon_dir/$icon" "$dist/icons/$icon"
done
# The files that the worker keeps. "./" is the shell (index.html). The version is the hash of
# all of them, so a new build gives a new cache and the worker drops the old one.
precache=("./" "manifest.webmanifest" "perry_web_bg.$wasm_hash.wasm" "perry_web.$js_hash.js")
for icon in "$dist"/icons/*.png; do precache+=("icons/$(basename "$icon")"); done
sw_version=$(
  {
    shasum -a 256 "$dist/index.html"
    for f in "${precache[@]:1}"; do shasum -a 256 "$dist/$f"; done
  } | cut -d' ' -f1 | shasum -a 256 | cut -c1-12
)
precache_json=$(printf '"%s",' "${precache[@]}")
precache_json="[${precache_json%,}]"
sed -e "s/__SW_VERSION__/$sw_version/" -e "s|\[\"__SW_PRECACHE__\"\]|$precache_json|" \
  "$web_dir/web/sw.js" > "$dist/sw.js"
if grep -q '__SW_[A-Z]*__' "$dist/sw.js"; then
  echo "sw.js has an unreplaced placeholder" >&2
  exit 1
fi
ls -l "$dist"
