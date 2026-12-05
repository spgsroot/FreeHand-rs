#!/bin/sh
# Install the native Freehand CLI from a release archive, verifying its SHA-256 checksum before touching the binary.
#
#   curl -fsSL https://raw.githubusercontent.com/spgsroot/FreeHand-rs/main/install.sh | sh
#   FREEHAND_VERSION=0.1.2 sh install.sh
#
# This installer writes only ${FREEHAND_BIN_DIR:-${XDG_BIN_HOME:-$HOME/.local/bin}}/freehand.
# It never writes under FREEHAND_HOME.
set -eu

version=${FREEHAND_VERSION:-}
target=${FREEHAND_TARGET:-}
bin_dir=${FREEHAND_BIN_DIR:-${XDG_BIN_HOME:-$HOME/.local/bin}}
base_url=${FREEHAND_BASE_URL:-}
archive=${FREEHAND_ARCHIVE:-}
checksums=${FREEHAND_CHECKSUMS:-}

usage() {
    cat >&2 <<'EOF'
usage: install.sh [--version VERSION] [--target TARGET] [--bin-dir DIR]
                         [--archive FILE --checksums FILE] [--base-url URL]

Environment equivalents: FREEHAND_VERSION, FREEHAND_TARGET, FREEHAND_BIN_DIR,
FREEHAND_ARCHIVE, FREEHAND_CHECKSUMS, FREEHAND_BASE_URL.
EOF
    exit 2
}
while [ "$#" -gt 0 ]; do
    case "$1" in
        --version) [ "$#" -ge 2 ] || usage; version=$2; shift 2 ;;
        --target) [ "$#" -ge 2 ] || usage; target=$2; shift 2 ;;
        --bin-dir) [ "$#" -ge 2 ] || usage; bin_dir=$2; shift 2 ;;
        --archive) [ "$#" -ge 2 ] || usage; archive=$2; shift 2 ;;
        --checksums) [ "$#" -ge 2 ] || usage; checksums=$2; shift 2 ;;
        --base-url) [ "$#" -ge 2 ] || usage; base_url=$2; shift 2 ;;
        --help|-h) sed -n '2,7p' "$0" | sed 's/^# //'; exit 0 ;;
        *) echo "error: unknown argument: $1" >&2; usage ;;
    esac
done

fail() { echo "error: $*" >&2; exit 1; }

safe_asset() {
    case "$1" in
        freehand-*.tar.gz) ;;
        *) fail "unexpected archive name: $1" ;;
    esac
    case "$1" in
        *[!A-Za-z0-9._+-]*) fail "unsafe archive name: $1" ;;
    esac
}

if [ -z "$target" ]; then
    case "$(uname -s)" in
        Darwin) os=apple-darwin ;;
        Linux) os=unknown-linux-gnu ;;
        *) fail "unsupported operating system: $(uname -s); Freehand supports macOS and Linux" ;;
    esac
    case "$(uname -m)" in
        arm64|aarch64) arch=aarch64 ;;
        x86_64|amd64) arch=x86_64 ;;
        *) fail "unsupported architecture: $(uname -m)" ;;
    esac
    target="$arch-$os"
fi
case "$target" in
    ''|*[!A-Za-z0-9_.-]*) fail "invalid target: $target" ;;
esac
case "$version" in
    *[!0-9A-Za-z.+-]*) fail "invalid FREEHAND_VERSION: $version" ;;
esac
[ -n "$bin_dir" ] || fail "FREEHAND_BIN_DIR is empty"

tmp=$(mktemp -d "${TMPDIR:-/tmp}/freehand-install.XXXXXX")
staged=
cleanup() {
    rm -rf "$tmp"
    if [ -n "$staged" ]; then rm -f "$staged"; fi
}
trap cleanup EXIT HUP INT TERM

fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -fLsS --retry 3 -o "$2" "$1"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$2" "$1"
    else
        fail "neither curl nor wget is available to download $1"
    fi
}

if [ -z "$archive" ]; then
    if [ -z "$base_url" ]; then
        if [ -n "$version" ]; then
            base_url="https://github.com/spgsroot/FreeHand-rs/releases/download/v$version"
        else
            base_url="https://github.com/spgsroot/FreeHand-rs/releases/latest/download"
        fi
    fi
    manifest="$tmp/SHA256SUMS-cli.txt"
    fetch "$base_url/SHA256SUMS-cli.txt" "$manifest" || fail \
        "no release checksum manifest; see https://github.com/spgsroot/FreeHand-rs#install for source installation"
    suffix="-$target.tar.gz"
    asset=$(awk -v suffix="$suffix" '
        index($2, "freehand-") == 1 &&
        substr($2, length($2) - length(suffix) + 1) == suffix { print $2; exit }
    ' "$manifest")
    [ -n "$asset" ] || fail "SHA256SUMS-cli.txt has no archive for $target"
    case "$asset" in
        freehand-*"$target.tar.gz") ;;
        *) fail "SHA256SUMS-cli.txt names an unexpected archive: $asset" ;;
    esac
    safe_asset "$asset"
    if [ -n "$version" ] && [ "$asset" != "freehand-$version-$target.tar.gz" ]; then
        fail "the release has $asset, not freehand-$version-$target.tar.gz"
    fi
    archive="$tmp/$asset"
    fetch "$base_url/$asset" "$archive"
    checksums=$manifest
else
    [ -f "$archive" ] || fail "no archive at $archive"
    [ -n "$checksums" ] || fail "a local archive needs FREEHAND_CHECKSUMS (or --checksums) so it can be verified"
    [ -f "$checksums" ] || fail "no checksum file at $checksums"
fi

asset=$(basename "$archive")
safe_asset "$asset"
expected=$(awk -v name="$asset" '$2 == name { print tolower($1); exit }' "$checksums")
case "$expected" in
    *[!0-9a-f]*|'') fail "SHA256SUMS-cli.txt has no valid SHA-256 entry for $asset" ;;
esac
[ "${#expected}" -eq 64 ] || fail "the SHA-256 entry for $asset is not 64 hexadecimal characters"
if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$archive" | awk '{print tolower($1)}')
else
    actual=$(shasum -a 256 "$archive" | awk '{print tolower($1)}')
fi
[ "$actual" = "$expected" ] || fail \
    "checksum mismatch for $asset (expected $expected, got $actual); nothing was installed"

# Inspect the archive without extracting it. Only one freehand member is read later, through tar's stdout, so no
# archive-controlled path is ever created.
tar -tzf "$archive" > "$tmp/members" || fail "$asset is not a readable tar archive"
[ -s "$tmp/members" ] || fail "$asset is empty; nothing was installed"
if grep -Eq '(^/|(^|/)\.\./)' "$tmp/members"; then
    fail "$asset contains an absolute or parent-directory path; nothing was installed"
fi
duplicates=$(LC_ALL=C sort "$tmp/members" | uniq -d)
[ -z "$duplicates" ] || fail "$asset contains duplicate members: $duplicates"
while IFS= read -r name; do
    case "$name" in
        ''|*[!A-Za-z0-9._/-]*) fail "unsafe archive member: $name" ;;
    esac
done < "$tmp/members"

member=$(awk '/^(.*\/)?freehand$/ { print; exit }' "$tmp/members")
count=$(awk '/^(.*\/)?freehand$/ { count++ } END { print count + 0 }' "$tmp/members")
[ "$count" = 1 ] || fail "$asset must contain exactly one freehand member, found $count"
prefix=${member%freehand}
dir=${prefix%/}
while IFS= read -r name; do
    case "$name" in
        "$prefix"freehand|"$prefix"LICENSE) ;;
        "$dir"/) ;;
        *) fail "unexpected archive member: $name" ;;
    esac
done < "$tmp/members"

tar -tvzf "$archive" > "$tmp/verbose" || fail "$asset is not a readable tar archive"
while IFS= read -r name; do
    type=$(awk -v name="$name" 'substr($0, length($0) - length(name) + 1) == name {
        print substr($0, 1, 1); exit }' "$tmp/verbose")
    case "$name" in
        "$prefix"freehand|"$prefix"LICENSE)
            [ "$type" = "-" ] || fail "$name is not a regular file" ;;
        "$dir"/)
            [ "$type" = "d" ] || fail "$name is not a directory" ;;
    esac
done < "$tmp/members"

mkdir -p "$bin_dir"
if [ -d "$bin_dir/freehand" ]; then
    fail "destination $bin_dir/freehand is a directory; remove it before installing"
fi
staged=$(mktemp "$bin_dir/.freehand.XXXXXX") || fail "could not create a staging file in $bin_dir"
tar -xOf "$archive" "$member" > "$staged" || fail "could not read $member from $asset"
chmod 755 "$staged"
# Same-directory rename is atomic: an interrupted copy or a failed write leaves the old binary in place.
mv -f "$staged" "$bin_dir/freehand"
staged=

case ":$PATH:" in
    *":$bin_dir:"*) ;;
    *) echo "Add $bin_dir to PATH to run freehand from this shell." ;;
esac
installed_version=${asset#freehand-}
installed_version=${installed_version%-$target.tar.gz}
echo "Freehand $installed_version installed to $bin_dir/freehand"
