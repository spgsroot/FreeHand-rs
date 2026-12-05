#!/bin/sh
# Bundle the native app with this checkout's root `freehand` binary and its guarded daemon.
set -eu
cd "$(dirname "$0")/.."
root=$(cd ../.. && pwd)
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}"

cargo build --locked --manifest-path "$root/Cargo.toml" --release --bin freehand
home=$(mktemp -d)
FREEHAND_HOME="$home" "$root/target/release/freehand" --version
rm -rf "$home"

install -d resources/freehand
install -m 755 "$root/target/release/freehand" resources/freehand/freehand

signed=0
if [ -n "${FREEHAND_UPDATER_PUBKEY:-}" ] &&
  { [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ] || [ -n "${TAURI_SIGNING_PRIVATE_KEY_PATH:-}" ]; }; then
  signed=1
  set -- --config '{"bundle":{"createUpdaterArtifacts":true}}' "$@"
fi

# The Electron job exports the notarization key file as APPLE_API_KEY; Tauri wants the p8 in
# APPLE_API_KEY_PATH and the Key ID in APPLE_API_KEY.
if [ -n "${APPLE_API_KEY:-}" ] && [ -f "$APPLE_API_KEY" ]; then
  APPLE_API_KEY_PATH="$APPLE_API_KEY"
  if [ -n "${APPLE_API_KEY_ID:-}" ]; then
    APPLE_API_KEY="$APPLE_API_KEY_ID"
  fi
  export APPLE_API_KEY APPLE_API_KEY_PATH
fi

version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
root_version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$root/Cargo.toml" | head -1)
if [ "$version" != "$root_version" ]; then
  echo "Desktop and CLI versions do not match" >&2
  exit 1
fi

cargo tauri build "$@"

if [ "$signed" -eq 1 ]; then
  sh scripts/updater-assets.sh
else
  rm -rf target/release/bundle/updater target/debug/bundle/updater
fi
sh scripts/stage-native.sh
