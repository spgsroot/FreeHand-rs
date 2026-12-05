#!/bin/sh
# Copy one platform's Tauri installers and signed updater assets under the exact release names
# the native publisher and the app's update contract expect.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
profile=release
if [ "${TAURI_ENV_DEBUG:-}" = "true" ]; then
  profile=debug
fi
bundle=target/$profile/bundle
out=$bundle/native-release
rm -rf "$out"
mkdir -p "$out"

case "$(uname -s)" in
  Darwin)
    arch=$(uname -m)
    suffix=""
    if [ "$arch" = "arm64" ] || [ "$arch" = "aarch64" ]; then
      suffix="-arm64"
    fi
    dmg=$(ls "$bundle"/dmg/*.dmg | head -1)
    cp "$dmg" "$out/Freehand-$version$suffix.dmg"
    ;;
  Linux)
    appimage=$(ls "$bundle"/appimage/*.AppImage | head -1)
    deb=$(ls "$bundle"/deb/*.deb | head -1)
    rpm=$(ls "$bundle"/rpm/*.rpm | head -1)
    cp "$appimage" "$out/Freehand-$version.AppImage"
    cp "$deb" "$out/freehand-desktop_${version}_amd64.deb"
    cp "$rpm" "$out/freehand-desktop-${version}.x86_64.rpm"
    ;;
  *)
    echo "No native release layout for $(uname -s)" >&2
    exit 1
    ;;
esac

if [ -d "$bundle/updater" ]; then
  cp "$bundle"/updater/* "$out"/
fi
