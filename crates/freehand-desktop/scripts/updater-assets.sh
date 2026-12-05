#!/bin/sh
# Copy this platform's signed Tauri updater artifact under the release asset name the manifest
# and the app's expected URL use. Runs only after a build with an updater signing key.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
profile=release
if [ "${TAURI_ENV_DEBUG:-}" = "true" ]; then
  profile=debug
fi
bundle=target/$profile/bundle
out=$bundle/updater
rm -rf "$out"
mkdir -p "$out"

case "$(uname -s)" in
  Darwin)
    arch=$(uname -m)
    name="Freehand-$version.app.tar.gz"
    if [ "$arch" = "arm64" ] || [ "$arch" = "aarch64" ]; then
      name="Freehand-$version-arm64.app.tar.gz"
    fi
    source=$(ls "$bundle"/macos/*.app.tar.gz | head -1)
    cp "$source" "$out/$name"
    cp "$source.sig" "$out/$name.sig"
    ;;
  Linux)
    name="Freehand-$version.AppImage"
    source=$(ls "$bundle"/appimage/*.AppImage | head -1)
    cp "$source" "$out/$name"
    cp "$source.sig" "$out/$name.sig"
    ;;
  *)
    echo "No signed native updater asset for $(uname -s)" >&2
    exit 1
    ;;
esac
