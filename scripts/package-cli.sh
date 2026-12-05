#!/bin/sh
# Builds one versioned native CLI archive for a target triple and refreshes SHA256SUMS-cli.txt beside it.
#
#   sh scripts/package-cli.sh --target aarch64-apple-darwin --out dist
#   sh scripts/package-cli.sh --target fixture-target --binary ./fake-freehand --out staging
#
# The archive is freehand-<version>-<target>.tar.gz with freehand and LICENSE inside a same-named directory.
set -eu
cd "$(dirname "$0")/.."

target=
binary=
out=dist
while [ "$#" -gt 0 ]; do
    case "$1" in
        --target) [ "$#" -ge 2 ] || { echo "error: --target needs a value" >&2; exit 2; }; target=$2; shift 2 ;;
        --binary) [ "$#" -ge 2 ] || { echo "error: --binary needs a value" >&2; exit 2; }; binary=$2; shift 2 ;;
        --out) [ "$#" -ge 2 ] || { echo "error: --out needs a value" >&2; exit 2; }; out=$2; shift 2 ;;
        --help|-h) sed -n '2,6p' "$0" | sed 's/^# //'; exit 0 ;;
        *) echo "error: unknown argument: $1" >&2; exit 2 ;;
    esac
done

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\([^"]*\)"/\1/p' Cargo.toml)
[ -n "$version" ] || { echo "error: cannot read the workspace version from Cargo.toml" >&2; exit 1; }
case "${target:-}" in
    ''|*[!A-Za-z0-9_.-]*) echo "error: --target is required and must be a target triple" >&2; exit 2 ;;
esac
case "$version" in
    *[!A-Za-z0-9_.-]*) echo "error: the workspace version is not archive-safe: $version" >&2; exit 1 ;;
esac

mkdir -p "$out"
if [ -z "$binary" ]; then
    cargo build --locked --release --target "$target" --bin freehand
    binary="target/$target/release/freehand"
fi
[ -f "$binary" ] || { echo "error: no binary at $binary" >&2; exit 1; }

name="freehand-$version-$target"
stage=$(mktemp -d "${TMPDIR:-/tmp}/freehand-package.XXXXXX")
trap 'rm -rf "$stage"' EXIT HUP INT TERM
mkdir "$stage/$name"
cp "$binary" "$stage/$name/freehand"
cp LICENSE "$stage/$name/LICENSE"
chmod 755 "$stage/$name/freehand"

archive="$out/$name.tar.gz"
# COPYFILE_DISABLE keeps macOS AppleDouble files out of the archive; there is no equivalent on Linux, where it is inert.
COPYFILE_DISABLE=1 tar -czf "$archive" -C "$stage" "$name"

checksum() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1"
    else
        shasum -a 256 "$1"
    fi | awk '{print $1}'
}
line="$(checksum "$archive")  $(basename "$archive")"
manifest="$out/SHA256SUMS-cli.txt"
{
    if [ -f "$manifest" ]; then
        grep -vF "  $(basename "$archive")" "$manifest" || true
    fi
    printf '%s\n' "$line"
} | LC_ALL=C sort > "$manifest.tmp"
mv "$manifest.tmp" "$manifest"
echo "$archive"
echo "$manifest"
