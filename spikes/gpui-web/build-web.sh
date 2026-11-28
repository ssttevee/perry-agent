#!/usr/bin/env bash
# Build the web bundle into dist/. Use `./build-web.sh release` for a release build.
set -euo pipefail
cd "$(dirname "$0")"
profile="${1:-debug}"
export GIT_CONFIG_GLOBAL=/dev/null CARGO_NET_GIT_FETCH_WITH_CLI=true
if [ "$profile" = release ]; then
  cargo build --lib --target wasm32-unknown-unknown --release
  wasm=target/wasm32-unknown-unknown/release/perry_gpui_spike.wasm
else
  cargo build --lib --target wasm32-unknown-unknown
  wasm=target/wasm32-unknown-unknown/debug/perry_gpui_spike.wasm
fi
rm -rf dist
mkdir -p dist
# The wasm-bindgen CLI version must match the wasm-bindgen crate version in Cargo.lock.
wasm-bindgen --target web --no-typescript --out-dir dist "$wasm"
cp web/index.html dist/index.html
if [ "$profile" = release ] && [ "${WASM_OPT:-1}" = 1 ]; then
  cp dist/perry_gpui_spike_bg.wasm dist/perry_gpui_spike_bg.unopt.wasm
  "${WASM_OPT_BIN:-wasm-opt}" -Oz --enable-bulk-memory --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int --enable-multivalue --enable-reference-types --enable-simd -o dist/perry_gpui_spike_bg.wasm dist/perry_gpui_spike_bg.unopt.wasm
fi
ls -l dist
