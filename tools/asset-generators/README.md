# Asset generators

Offline maintenance tooling for the model and file-type assets that the native application ships:

- `src/freehand/model-metadata.json` — the models.dev capability snapshot.
- `src/freehand/model-icons.json` — model-to-brand index and the kept brand SVGs.
- `crates/freehand-web/src/file_icons.rs` and `src/freehand/web/file-icons.css` — the browser's file-type icons.

These replace `scripts/model-metadata.py`, `scripts/model-icons.py` and the former
`crates/freehand-web/scripts/gen-file-icons.mjs`. Nothing here reaches the network or executes
JavaScript from an upstream package; every input is an explicit local JSON file. The crate is
standalone, so none of its dependencies enter the `freehand` runtime workspace.

## Commands

Run from the repository root:

```bash
# Regenerate the model capability snapshot from a downloaded models.dev api.json.
cargo run --release --manifest-path tools/asset-generators/Cargo.toml -- \
    model-metadata --catalog /path/to/api.json

# Regenerate the brand-icon index and its SVGs. --catalog-date keeps the output reproducible.
cargo run --release --manifest-path tools/asset-generators/Cargo.toml -- \
    model-icons --catalog /path/to/api.json --icons /path/to/icons.json --catalog-date 2026-01-02

# Regenerate the Rust lookup table and its CSS colours.
cargo run --release --manifest-path tools/asset-generators/Cargo.toml -- \
    file-icons --manifest /path/to/file-icons.json
```

`--output`, `--css` and `--rust` select different destinations. An empty catalog, an
unknown value, or a missing SVG is an error and leaves the existing output untouched.

## Icon-set manifest

The maintainer extracts the explicit static literals from the upstream package once; this tool
never evaluates the package's JavaScript. A manifest has the version and the available slugs, and
the SVG bodies (the tool keeps only the icons some model or service name resolves to):

```json
{
  "version": "1.2.3",
  "icons": ["claude", "claude-color", "openai"],
  "svg": {
    "claude-color": "<svg viewBox=\"0 0 16 16\"><path d=\"...\"/></svg>"
  }
}
```

Whitespace between SVG tags is collapsed as before.

## File-icon manifest

The file-icon manifest holds the already extracted symbols, the upstream file-name and extension
tables, and the colours (light/dark pairs). The generator adds the Lucide `pdf`, `word` and `slides`
marks, forces the document/table/image extension overrides, and fills missing colours with
`default_color`.

```json
{
  "package": "@pierre/trees",
  "version": "1.0.0",
  "owner": "Pierre",
  "license": "Apache License 2.0",
  "copyright": "Copyright The Pierre Computer Company",
  "url": "https://www.npmjs.com/package/@pierre/trees",
  "symbols": {"rust": "<path fill=\"currentColor\" d=\"...\"/>"},
  "names": {"Cargo.toml": "rust"},
  "exts": {"rs": "rust"},
  "colors": {"rust": ["#d47628", "#ffa359"]},
  "default_color": ["#84848a", "#adadb1"]
}
```

## Tests

```bash
cargo fmt --check
CARGO_INCREMENTAL=0 cargo clippy --offline --all-targets -j 1 -- -D warnings
CARGO_INCREMENTAL=0 cargo test --offline -j 1
```

The golden files under `tests/fixtures/expected/` were produced from the same synthetic fixtures.
The file-icon goldens now include the Rust table rendered from the same manifest. Further tests
hold the generator against the committed snapshots: the metadata must re-render byte for byte, and
the committed icon index must resolve the same model names the native web table does.
