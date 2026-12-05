#!/usr/bin/env bash
# Build the exact integration release checkout into the official Linux archive set, then stage it.
#
#   FREEHAND_RELEASE_CHECKOUT=/path/to/release/checkout tests/build_native_cli.sh
#
# The checkout must be the integration/release revision. The script uses the release repository's
# own scripts/package-cli.sh, so archive names, version and SHA256SUMS-cli.txt follow the release
# contract. Docker is used only for the two bounded Linux builds.
set -euo pipefail
crate="$(cd "$(dirname "$0")/.." && pwd)"
checkout="${FREEHAND_RELEASE_CHECKOUT:?set FREEHAND_RELEASE_CHECKOUT to the exact release checkout}"
image="${FREEHAND_NATIVE_IMAGE:-rust:slim-trixie}"
revision="$(git -C "$checkout" rev-parse HEAD)"
version="$(git -C "$checkout" show "$revision:Cargo.toml" |
    sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\([^"]*\)"/\1/p')"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
archives="$work/archives"
mkdir -p "$archives"

build_one() {
    local platform="$1" triple="$2"
    git -C "$checkout" archive "$revision" | docker run --rm -i --platform "$platform" \
        -v "$work":/out -e CARGO_BUILD_JOBS=1 -e TARGET="$triple" "$image" bash -c '
            set -e
            export DEBIAN_FRONTEND=noninteractive
            apt-get update -qq
            apt-get install -y -qq --no-install-recommends pkg-config libssl-dev >/dev/null
            mkdir -p /src
            tar -C /src -xf -
            cd /src
            cargo build --locked --release --bin freehand
            target/release/freehand --version
            sh scripts/package-cli.sh --target "$TARGET" --binary target/release/freehand --out /out/archives
        '
}

build_one linux/arm64 aarch64-unknown-linux-gnu
build_one linux/amd64 x86_64-unknown-linux-gnu
"$crate/scripts/stager.sh" --release-dir "$archives" --source-revision "$revision" \
    --source-checkout "$checkout" --version "$version" \
    --out "$crate/python/freehand_harbor_assets"
