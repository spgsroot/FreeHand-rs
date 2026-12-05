#!/bin/sh
# Rebuilds the browser module served by the native `freehand web` (src/web/assets.rs).
#
# wasm-pack runs cargo and then `wasm-bindgen --target web` with the wasm-bindgen version pinned in
# Cargo.lock. The output is committed, so the page keeps its no-build-step promise; run this from the
# repository root after changing crates/freehand-web:
#   rustup target add wasm32-unknown-unknown
#   sh scripts/web-wasm.sh
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in
  '') check=false ;;
  --check) check=true ;;
  *) printf 'Usage: %s [--check]\n' "$0" >&2; exit 2 ;;
esac
output=$(mktemp -d "${TMPDIR:-/tmp}/freehand-wasm.XXXXXX")
trap 'rm -rf "$output"' EXIT
trap 'exit 1' HUP INT TERM
wasm-pack build crates/freehand-web --target web --release --out-dir "$output" --locked
for file in freehand_web.js freehand_web_bg.wasm; do
  if "$check"; then
    cmp -s "$output/$file" "src/web/wasm/$file" || {
      printf '%s is stale; run sh scripts/web-wasm.sh\n' "$file" >&2; exit 1
    }
  else
    cp "$output/$file" "src/web/wasm/$file"
  fi
done
