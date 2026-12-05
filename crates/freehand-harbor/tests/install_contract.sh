#!/usr/bin/env bash
# Install the adapter through the wheel or maturin develop, then run the synthetic Harbor host contract.
#
# Required: staged release artifacts. Either set FREEHAND_HARBOR_RELEASE_DIR and
# FREEHAND_HARBOR_SOURCE_REVISION, or run tests/build_native_cli.sh first.
#
#   tests/install_contract.sh              # build + install a wheel
#   tests/install_contract.sh --develop    # editable/develop install into the temp venv
set -euo pipefail
crate="$(cd "$(dirname "$0")/.." && pwd)"
python="${FREEHAND_HARBOR_PYTHON:-python3.12}"
maturin="${MATURIN:-maturin}"
develop=0
[ "${1:-}" = "--develop" ] && develop=1

if [ -n "${FREEHAND_HARBOR_RELEASE_DIR:-}" ]; then
    "$crate/scripts/stager.sh" --release-dir "$FREEHAND_HARBOR_RELEASE_DIR"         --source-revision "${FREEHAND_HARBOR_SOURCE_REVISION:?set the release checkout revision}"         --out "$crate/python/freehand_harbor_assets"
else
    "$crate/scripts/stager.sh" --check --out "$crate/python/freehand_harbor_assets"
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
venv="$work/venv"
"$python" -m venv "$venv"
site="$("$venv/bin/python" -c 'import site; print(site.getsitepackages()[0])')"
if [ "$develop" = 1 ]; then
    (cd "$crate" && VIRTUAL_ENV="$venv" CARGO_BUILD_JOBS=1 "$maturin" develop --profile dev --jobs 1)
    # maturin's editable pth exposes the extension and assets; install the minimal glue package
    # explicitly because wheel include entries are not installed in develop mode.
    cp -R "$crate/python/freehand" "$site/"
else
    (cd "$crate" && CARGO_BUILD_JOBS=1 "$maturin" build --profile dev --jobs 1 --interpreter "$python" -o "$work/dist")
    "$venv/bin/pip" -q install --no-deps "$work"/dist/*.whl
fi
if "$venv/bin/pip" show freehand-ai >/dev/null 2>&1; then
    echo "freehand-ai must not be installed in the cutover proof" >&2
    exit 1
fi
# Fake Harbor modules keep the host proof offline; the wheel itself supplies the freehand glue
# package and the native assets.
cp -R "$crate/tests/fake_harbor/harbor" "$site/"
FREEHAND_HARBOR_INSTALLED=1 PYTHONPATH="$site" "$venv/bin/python" "$crate/tests/host_contract.py"
