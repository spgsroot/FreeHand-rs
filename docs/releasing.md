# Releasing Freehand

Freehand ships the native CLI and the native desktop app from one version. The Cargo workspace,
`crates/freehand-desktop/Cargo.toml` and `crates/freehand-harbor/native.json` must carry the same version before a
release candidate is built.

## Required checks

A `vX.Y.Z` tag runs [the shared CI workflow](../.github/workflows/ci.yml) on the release commit through
[`release.yml`](../.github/workflows/release.yml). That workflow only validates the ref: it never publishes a package, a
GitHub release, or any other artifact. The desktop release is a separate manual workflow.

The shared checks cover:

- the workflow checks: actionlint, the CI/release contract tests and the workflow helper scripts;
- the native Rust lane on Linux and macOS: locked metadata, formatting, clippy on every workspace target, the
  native release-publisher tests, desktop and Harbor tests, the committed Wasm against a fresh build, and a
  `cargo install --locked --path . --bin freehand` smoke test;
- native browser acceptance on Linux and macOS with Chrome installed;
- a final result that rejects failed, cancelled, missing or unexpectedly skipped checks.

Release callers always run the full shared checks, even for documentation-only release commits. See [CI](ci.md).

## Native CLI artifacts

The native CLI is packaged with:

```sh
sh scripts/package-cli.sh --target aarch64-apple-darwin
sh scripts/package-cli.sh --target x86_64-apple-darwin
sh scripts/package-cli.sh --target x86_64-unknown-linux-gnu
sh scripts/package-cli.sh --target aarch64-unknown-linux-gnu
```

Each command builds `target/<triple>/release/freehand` unless `--binary` names an already-built executable, writes
`freehand-<version>-<target>.tar.gz` (the binary and `LICENSE` inside a same-named directory), and refreshes
`SHA256SUMS-cli.txt` in the output directory. The version comes from `[workspace.package]` in `Cargo.toml`, so the
archive name cannot drift from `freehand --version`.

`install.sh` is the public installer and the only install path the documentation advertises. It requires a POSIX
shell, `mktemp`, `awk`, `tar`, `curl` or `wget`, and `sha256sum` or `shasum`; Python and uv are not needed. It detects
`uname -s`/`uname -m`, fetches `SHA256SUMS-cli.txt` and the matching archive, verifies the archive's SHA-256 **before
extraction**, rejects absolute and parent-directory tar members, and stages the binary in the destination directory
before a same-directory rename. Any checksum, download, extraction or write failure leaves the previous `freehand`
executable in place. Set `FREEHAND_VERSION` to pin a release tag, `FREEHAND_TARGET` to override the detected triple,
or `FREEHAND_ARCHIVE`/`FREEHAND_CHECKSUMS` for a local staged archive and manifest. The destination is
`${FREEHAND_BIN_DIR:-${XDG_BIN_HOME:-$HOME/.local/bin}}`, and the installer never writes under `FREEHAND_HOME`.

The native `freehand update` command resolves its own executable with `current_exe()`, passes that parent as
`FREEHAND_BIN_DIR` to the copy of `install.sh` compiled into the binary, and reuses the same manifest, verification
and atomic-rename contract. It selects the newest published canonical `vX.Y.Z` release that is strictly newer than
the running version, skipping drafts and malformed tags; there is no downgrade. It refuses a Cargo target directory
as a source checkout and never downloads or executes a release script. `FREEHAND_UPDATE_API` may point release
discovery at a mirror or local test server, and `FREEHAND_BASE_URL` does the same for the installer's assets.

`.github/workflows/cli-native.yml` is reusable. It runs the shared checks unless its caller already did, builds all
four archives on a `v*` tag or manual dispatch, verifies the merged `SHA256SUMS-cli.txt` against every archive, and
installs the Linux x64 archive through `install.sh` before uploading one workflow artifact. It never creates a
release and never uploads a release asset. `tests/cli_package.rs` covers the archive layout, successful replacement,
an isolated existing profile, a bad checksum, a corrupt archive, and a missing checksum manifest without network
access.

### Publishing a native release

Tag builds are artifact-only. The Desktop release workflow is the single publisher. When it runs with `publish=true`,
its `cli` job calls `cli-native.yml` with `checks: false` (the desktop workflow already ran the shared checks) and its
`publish` job downloads the CLI artifact, copies it into the merged native release directory, and runs the Rust
`native-release` helper from `crates/freehand-desktop/tools/native-release`. The helper verifies both checksum files
and the exact four-target CLI archive set **before** it creates one draft release. It refuses an existing release or
an existing asset, so it cannot overwrite a tag or a partial draft.

No actual release is created by tests, and this repository has not exercised the public publish path. When a release
does not publish, both workflows leave the verified artifacts in the workflow run.

## Desktop release

`crates/freehand-desktop` is a Tauri 2 application. Its `scripts/package.sh` builds the root `freehand` binary,
checks it with an isolated profile, stages it as the bundled CLI, and runs `cargo tauri build`.

`.github/workflows/desktop-release.yml` runs a `package` job for macOS Apple Silicon, macOS Intel and Ubuntu 24.04.
It requires Rust 1.98.1 and Tauri CLI 2.13 and uploads the merged native release directory, including:

- macOS `.dmg`;
- Linux `.AppImage`, `.deb` and x86_64 `.rpm`;
- updater artifacts when a Tauri signing key is present;
- the partial manifests and checksums produced by the native packaging scripts.

The native-release helper merges the manifests, rejects a mismatched version, channel, signature setting or archive
set, and publishes one draft when `publish=true`. The package job always uploads its verified artifacts; publishing
is a separate job.

Tauri's platform requirements for building from source are, on Ubuntu 24.04, `libwebkit2gtk-4.1-dev`,
`libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `libssl-dev`, `build-essential`, `pkg-config`, `rpm`
and `xz-utils`. See [crates/freehand-desktop/README.md](../crates/freehand-desktop/README.md) for the current file
list and known gaps.

### Signing and updates

When a build carries `FREEHAND_UPDATER_PUBKEY` and `TAURI_SIGNING_PRIVATE_KEY`, `package.sh` enables
`createUpdaterArtifacts`, renames the signed bundles and writes the updater metadata the native-release helper
expects. The updater verifies the signed version and bundle signature before download and again before install, and
only accepts the exact versioned release asset URL. macOS signing and notarization use Tauri's `APPLE_*`
environment variables; an unsigned preview is built with `--no-sign`.

**Signing and publishing are unverified.** No real Developer ID, notarization credential or updater signing key has
been used to produce a published build, and the public update matrix has not been exercised. Repository tests cover
configuration and a throwaway-key local signature proof, not a signed end-to-end upgrade. A green workflow is not
evidence that a signed installer exists.

## Platform targets

- CLI and web: macOS Apple Silicon/Intel and Linux x86_64/aarch64 (glibc), including Linux under WSL2. Native
  Windows: **coming soon**. Archives exist for `aarch64-apple-darwin`, `x86_64-apple-darwin`,
  `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`.
- Desktop: macOS Apple Silicon/Intel and Linux x64. Linux outputs are AppImage, deb and x86_64 RPM (for Fedora). The
  Ubuntu runner installs `rpm` and `xz-utils` for RPM packaging. This does not create a dnf repository; other Linux
  distributions, Linux ARM64 desktop packages and WSL2 desktop GUI builds are not covered.
- Native Windows desktop: **coming soon**.

A configured workflow is not evidence that a signed installer has shipped.

## Before publishing

1. Confirm the applicable Microsoft open-source, security, third-party and branding approvals with the maintainers.
2. Review the release diff, update the changelog and keep the Cargo workspace, desktop and Harbor versions aligned.
3. Run the native local checks from [CI](ci.md) on macOS and Linux, including the WebAssembly reproducibility check.
4. Run `cli-native.yml` for the release commit and verify the four archives and merged checksums. Do not publish a
   CLI tag; the desktop workflow owns the draft.
5. Select the intended release ref in **Desktop release (explicit)** and choose `channel=preview` (the default,
   includes GitHub prereleases) or `stable`. Leave `publish` false for an artifact-only build.
6. macOS normally requires signing and notarization credentials. The explicit `allow_unsigned=true` exception is
   permitted only for previews; those apps offer manual downloads, not automatic installation. Stable builds require
   a stable version and signed/notarized macOS artifacts. All builds require matching CLI and desktop versions.
7. With `publish=true`, verify that all three desktop runners and the CLI job succeeded, then confirm the native
   release helper created exactly one draft for the selected commit. Never move a published tag or overwrite an
   existing asset to retry a build.
8. On clean target machines, verify installation, sign-in, a small task, interrupt/resume and uninstall for the CLI
   and the desktop app. Before making a draft public, verify the signatures/notarization and perform the desktop
   update acceptance tests below.

Do not treat local partial test results or a workflow artifact upload as a substitute for the complete release
checks.

## Desktop update acceptance

The official feed is `microsoft/FreeHand` GitHub releases. Release discovery uses public metadata only and never
needs the user's GitHub or model credentials. After selecting a newer version, the native updater is pinned to that
release's metadata and assets.

Before advertising automatic updates, test two consecutive signed builds with the same Developer ID identity:

1. Install the older build on clean Apple Silicon and Intel Macs; repeat Intel-to-Apple-Silicon selection under
   Rosetta. Check a preview release with a numeric version, and check that a stable client does not select a
   prerelease.
2. Download, choose **Later**, then check again. Confirm it offers installation without redownloading. Restart the
   app before a separate attempt and confirm cached download verification and explicit installation confirmation.
3. Try with a running turn and with an integrated terminal. Both must block installation; drafts must survive the
   eventual restart. Refused shutdowns, offline checks, damaged downloads and signature mismatches must not quit the
   app.
4. Install and confirm the new app **and bundled CLI** versions, service restart, and retained sessions, settings and
   drafts. Repeat on Linux x64 for AppImage and deb, including package-manager permission failure and service
   recovery. RPM clients should offer the matching RPM download for a manual dnf upgrade, not an AppImage or deb.
5. For an unsigned preview, confirm the button opens the correct architecture's official installer instead of native
   installation. Clearly label the manual-install requirement in the release notes.

The published 0.1.0/0.1.1 clients require a one-time manual installation of a release containing the newer updater.
Repository code and offline tests cannot retroactively repair those binaries or prove a signed end-to-end upgrade.
