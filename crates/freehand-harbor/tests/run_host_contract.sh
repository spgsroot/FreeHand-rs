#!/usr/bin/env bash
# Build the extension and run the offline Harbor host contract against the real freehand package.
set -euo pipefail
crate="$(cd "$(dirname "$0")/.." && pwd)"
python="${FREEHAND_HARBOR_PYTHON:-python3.12}"
target="${CARGO_TARGET_DIR:-$crate/target}"
case "$target" in /*) ;; *) target="$crate/$target" ;; esac

(cd "$crate" && CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$target" PYO3_PYTHON="$python" cargo build --locked)
suffix="$("$python" -c 'import sysconfig; print(sysconfig.get_config_var("EXT_SUFFIX"))')"
build="$(mktemp -d)"
trap 'rm -rf "$build"' EXIT
lib="$(find "$target/debug" -maxdepth 1 \( -name 'libfreehand_harbor.dylib' -o -name 'libfreehand_harbor.so' \) | head -1)"
if [ -z "$lib" ]; then
    echo "no built extension under $target/debug" >&2
    exit 1
fi
mkdir -p "$build/freehand_harbor"
cp "$crate/python/freehand_harbor/__init__.py" "$build/freehand_harbor/__init__.py"
cp "$lib" "$build/freehand_harbor/_native$suffix"
PYTHONPATH="$build:$crate/python:$crate/tests/fake_harbor${PYTHONPATH:+:$PYTHONPATH}" "$python" "$crate/tests/host_contract.py"
