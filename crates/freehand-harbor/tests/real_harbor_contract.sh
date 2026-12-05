#!/usr/bin/env bash
# Run the selector against the released Harbor host package (not the fake_harbor stand-in).
#
#   FREEHAND_HARBOR_REAL_PYTHON=/path/to/venv/bin/python tests/real_harbor_contract.sh
#
# The interpreter must already have `harbor` 0.28 and its imports available. Set
# FREEHAND_HARBOR_WHEEL to reuse a wheel; otherwise this builds a dev wheel with maturin.
set -euo pipefail
crate="$(cd "$(dirname "$0")/.." && pwd)"
python="${FREEHAND_HARBOR_REAL_PYTHON:-python3.12}"
maturin="${MATURIN:-maturin}"

if ! "$python" - <<'PY'
import harbor
from harbor.agents.base import BaseAgent
from harbor.models.agent.context import AgentContext
PY
then
    echo "BLOCKED: $python cannot import the released harbor package" >&2
    exit 77
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
wheel="${FREEHAND_HARBOR_WHEEL:-}"
if [ -z "$wheel" ]; then
    (cd "$crate" && CARGO_BUILD_JOBS=1 "$maturin" build --profile dev --jobs 1 --interpreter "$python" -o "$work/dist")
    wheel="$(find "$work/dist" -name '*.whl' | head -1)"
fi
"$python" -m pip -q install --no-deps --target "$work/site" "$wheel"
FREEHAND_HARBOR_INSTALLED=1 FREEHAND_HARBOR_REAL=1 PYTHONPATH="$work/site" \
    "$python" "$crate/tests/host_contract.py"
