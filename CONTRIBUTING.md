# Contributing

This project welcomes contributions and suggestions. Most contributions require you to agree to a Contributor License
Agreement (CLA) declaring that you have the right to, and actually do, grant us the rights to use your contribution.
For details, visit https://cla.opensource.microsoft.com.

When you submit a pull request, a CLA bot will automatically determine whether you need to provide a CLA and decorate
the PR appropriately (e.g., status check, comment). Simply follow the instructions provided by the bot. You will only
need to do this once across all repos using our CLA.

This project has adopted the [Microsoft Open Source Code of Conduct](https://opensource.microsoft.com/codeofconduct/).
For more information see the [Code of Conduct FAQ](https://opensource.microsoft.com/codeofconduct/faq/) or contact
[opencode@microsoft.com](mailto:opencode@microsoft.com) with any additional questions or comments.

## Before you write code

Open an issue first for anything larger than a small fix, and say what you intend to change. It saves you from
writing something that will not be merged.

Freehand has one design rule: **minimal for the model, complete for the human.**

- Changes that serve the person at the keyboard (display, sessions, undo, export, providers, installation) are
  welcome.
- Changes that decide something for the model are out of scope: plan mode, todo tools, built-in sub-agents, automatic
  compaction, per-command approval prompts, fixed poll intervals.
- Changes to what the model sees (the system prompt in `src/freehand/prompt.md`, the tool descriptions, the status
  line, harness notes) change benchmark behaviour. Such a pull request needs benchmark evidence that it helps.

## Pull requests

The product and the agent loop are the Rust workspace:

```bash
cargo metadata --locked --format-version 1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

All four must pass. Additional checks depend on what changed:

- **Browser page or WebAssembly:** `sh scripts/web-wasm.sh --check` must match the committed module. After changing
  `crates/freehand-web`, regenerate it with `wasm-pack` 0.15.0 by running `sh scripts/web-wasm.sh` and commit
  `src/web/wasm/`. The script selects the crate's pinned Rust toolchain, independently of native builds.
- **Native browser acceptance:** run the Chrome suite listed in [CI checks](docs/ci.md) with Chrome or Chromium
  installed; `FREEHAND_CHROME` names a non-standard executable.
- **Desktop shell:** run `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings` and
  `cargo test --locked` with `--manifest-path crates/freehand-desktop/Cargo.toml`. Linux needs the Tauri
  prerequisites listed in [crates/freehand-desktop/README.md](crates/freehand-desktop/README.md).
- **Harbor adapter:** run the same three commands from `crates/freehand-harbor/`.
- **Native release publisher:** run them with `--manifest-path crates/freehand-desktop/tools/native-release/Cargo.toml`.
- **Bundled model or icon assets:** run `cargo test --manifest-path tools/asset-generators/Cargo.toml`; the
  generator commands and input manifests are in [tools/asset-generators/README.md](tools/asset-generators/README.md).
- **Workflows or release scripts:** run `actionlint` and `cargo test --locked -p freehand-ci`.

See [CI checks and troubleshooting](docs/ci.md) for the jobs and their local equivalents. In addition:

- Add or update a test for any change in behaviour. Tests run offline against scripted fake model APIs and synthetic
  daemons in `tests/`; never call a real model API from a test.
- The native benchmark path must not need Python inside a task container.
- Keep the Cargo workspace version, `crates/freehand-desktop/Cargo.toml` and
  `crates/freehand-harbor/native.json` aligned.
- Add a line under "Unreleased" in [CHANGELOG.md](CHANGELOG.md).
- Keep a pull request to one change.

You may use an AI agent to write code. You are responsible for the result: understand every line you submit, and
write the pull request description yourself. [AGENTS.md](AGENTS.md) has the rules an agent should follow in this
repository.

## Layout

```
src/runtime/                 agent loop, providers, traces and the benchmark turn (no Python in the container)
src/storage/                 profile, sessions, settings, credentials, hooks and workbench state on disk
src/tui/                     terminal interface, input editor and slash commands
src/web/                     loopback HTTP boundary, page assets and the native web service
crates/freehand-web/         browser terminal, composer and page renderer compiled to WebAssembly
crates/freehand-desktop/     Tauri 2 desktop shell around `freehand web --background --json`
crates/freehand-desktop/tools/native-release/  Rust release-matrix verifier and draft publisher
crates/freehand-harbor/      Harbor glue wheel, native extension and release-archive stager
tools/asset-generators/      offline model, metadata and file-icon generators
src/freehand/prompt.md       system prompt ({transcript_path} and {image_part} are filled in at startup)
scripts/                     archive packaging, WebAssembly build and release helpers
tests/                       offline Rust, browser and workflow-contract tests
```

The native binary carries the agent runtime, so a benchmark container needs no Python.

## Reporting bugs

Use the bug template. Include the Freehand version (`freehand --version`), the operating system, the provider and
model, and the steps to reproduce. `freehand sessions export <id>` produces a web page of a session; check it for
secrets before you attach it.

Security problems are not reported in issues: see [SECURITY.md](SECURITY.md).

## Releases

See [the release checklist](docs/releasing.md) for mandatory checks, native CLI archives, desktop signing and
platform targets.
