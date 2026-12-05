#!/bin/sh
# Build (no-op when current) and run the standalone Rust release stager.
set -eu
crate=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$crate/stager"
CARGO_BUILD_JOBS=1 cargo build --quiet
exec "$crate/stager/target/debug/freehand-harbor-stage" --pin "$crate/native.json" "$@"
