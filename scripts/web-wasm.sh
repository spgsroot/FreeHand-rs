#!/bin/sh
# Rebuilds the browser module served by the native `freehand web` (src/web/assets.rs).
#
# wasm-pack runs cargo and then `wasm-bindgen --target web` with the wasm-bindgen version pinned in
# Cargo.lock. The output is committed, so the page keeps its no-build-step promise; run this from the
# repository root after changing crates/freehand-web. Build from the crate to select its pinned Rust toolchain:
#   sh scripts/web-wasm.sh
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in
  '') check=false ;;
  --check) check=true ;;
  *) printf 'Usage: %s [--check]\n' "$0" >&2; exit 2 ;;
esac
if [ "$(uname -s):$(uname -m)" != Linux:x86_64 ]; then
  printf 'Browser assets must be built on Linux x86_64. See docs/ci.md for the build environment.\n' >&2
  exit 1
fi
output=$(mktemp -d "${TMPDIR:-/tmp}/freehand-wasm.XXXXXX")
trap 'rm -rf "$output"' EXIT
trap 'exit 1' HUP INT TERM
# Panic locations otherwise embed the local Cargo registry and checkout paths.
CARGO_HOME=$(cd "${CARGO_HOME:-$HOME/.cargo}" && pwd -P)
CARGO_ENCODED_RUSTFLAGS=$(printf '%s\037%s' \
  "--remap-path-prefix=$CARGO_HOME=/cargo" "--remap-path-prefix=$(pwd -P)=/freehand")
export CARGO_HOME CARGO_ENCODED_RUSTFLAGS
(
  cd crates/freehand-web
  rustc --version
  wasm-pack build --target web --release --out-dir "$output" --locked
)
stale=false
for file in freehand_web.js freehand_web_bg.wasm; do
  if "$check"; then
    cmp -s "$output/$file" "src/web/wasm/$file" || {
      printf '%s is stale; run sh scripts/web-wasm.sh\n' "$file" >&2
      if [ "$file" = freehand_web.js ]; then
        diff -u "src/web/wasm/$file" "$output/$file" | head -n 100
      fi
      stale=true
    }
  else
    cp "$output/$file" "src/web/wasm/$file"
  fi
done
if "$stale"; then
  exit 1
fi
