# CI: fast feedback, complete checks

The normal entry point is [CI](../.github/workflows/ci.yml). It runs for every PR and every push to `main`. Release
callers reuse it **on the release commit**, not on an unrelated green revision of `main`.

```text
change scope ──┐
workflow checks ─┴─► native (Linux, macOS) + native browser (Linux, macOS) ──► CI result
```

## What runs

| Check | Coverage |
| --- | --- |
| Change scope | Classifies documentation-only changes; every PR still gets a final check |
| Workflow checks | Actionlint, CI/release contract tests and the workflow helper scripts |
| Native Rust | `cargo metadata --locked`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` on Linux and macOS |
| Native Rust extras | Release-publisher, Tauri and Harbor tests, Wasm parity, and `cargo install --locked --path . --bin freehand` |
| Native browser | Chrome-driven acceptance of the native page, server, and workbench with `FREEHAND_REQUIRE_BROWSER=1` |
| CI result | Always runs; verifies that every applicable job succeeded and writes a readable summary |

The Linux native job also checks the Rust asset generators against their committed output fixtures.
The Harbor job uses Python 3.12 only as the host for the compiled adapter and its offline host contract.

The desktop release and `cli-native.yml` are artifact producers, not PR checks. `cli-native.yml` builds the four
native CLI archives, verifies the merged `SHA256SUMS-cli.txt`, and installs the Linux archive with `install.sh` before
uploading one workflow artifact. The desktop release workflow calls it only when publishing and merges the result
through the Rust native-release helper. Neither workflow uploads a release on a tag push; see
[Releasing](releasing.md).

A small allowlist of root documentation and files under `docs/` takes the quick path. A source change mixed with
docs, an unknown file type, a missing diff base, or any release caller takes the full native path. Renaming a source
file into documentation is still a source change. We do **not** skip the workflow with `paths-ignore`: every PR gets
a final check, including docs-only PRs.

Superseded PR runs and ordinary `main` runs are cancelled. Release callers have separate concurrency groups and are
not cancelled by ordinary CI runs.

## Required-check migration

Configure branch protection/rulesets to require **`CI result`**, rather than individual matrix job names. The former
`test (...)` and `ui` job names no longer exist, and platform jobs are intentionally skipped for documentation-only
PRs. Workflow files cannot change the repository's ruleset for you.

The result gate only accepts skipped platform jobs after a successful documentation-only classification. A failure,
cancellation, missing scope output or missing job result cannot pass the gate. Releases never use the docs exception.

## Reproduce locally

Run the same native checks from the repository root:

```sh
cargo metadata --locked --format-version 1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked

manifest=crates/freehand-desktop/tools/native-release/Cargo.toml
cargo fmt --manifest-path "$manifest" --all -- --check
cargo clippy --locked --manifest-path "$manifest" --all-targets -- -D warnings
cargo test --locked --manifest-path "$manifest"
cargo test --locked --manifest-path tools/asset-generators/Cargo.toml

(cd crates/freehand-harbor && cargo test --locked)
bash crates/freehand-harbor/tests/run_host_contract.sh   # Python 3.12 host; no model API or container
cargo test --manifest-path crates/freehand-desktop/Cargo.toml   # Linux needs the Tauri prerequisites
FREEHAND_REQUIRE_BROWSER=1 cargo test --locked \
  --test web_native_browser --test web_native_dialogs --test web_native_previews \
  --test web_native_settings --test web_native_sidebar --test web_native_workbench
```

For workflow or release-script changes, run the Workflow checks locally:

```sh
actionlint
cargo test --locked -p freehand-ci
```

### Wasm build

Run the Wasm generator on **Linux x86-64**, the same host as CI. A `linux/amd64` container also works on other
hosts. Cargo includes the host tools' crate hashes in Wasm symbol names, so matching Rust versions alone is not
enough. The script selects the [pinned Rust toolchain](../crates/freehand-web/rust-toolchain.toml) and normalizes
checkout and Cargo paths. Native Rust checks still use stable.

```sh
cargo install wasm-pack --version 0.15.0 --locked
sh scripts/web-wasm.sh          # regenerate the JavaScript and Wasm together
sh scripts/web-wasm.sh --check  # compare both outputs byte for byte
```

`tests/cli_package.rs` stages fake archives and exercises the success path and every failure path without network
access.

## Reading a red check

Start with the **CI result** job summary, then open the failed job's test output and artifacts. Do not infer the cause
from a red badge alone:

- A test assertion needs investigation; a passing rerun is evidence of instability, not proof of a fix.
- Native browser failures need the Chrome setup step output and the failure diagnostics. A missing browser must fail
  rather than silently skip the suite.
- A Wasm comparison failure means `src/web/wasm/` does not match its source; regenerate it with
  `sh scripts/web-wasm.sh` and review the diff.
- A release-matrix failure names a missing, extra, or checksum-mismatched archive. Do not weaken the manifest check
  to make a draft; fix the archive set instead.
- A green shared CI followed by a red draft-publish job is a **release** failure, not a test failure. The publisher
  refuses an existing release or asset and never overwrites one.

Compare actual job timings after rollout before promising a wall-clock target. Runner availability and the slowest
job still determine elapsed time.
