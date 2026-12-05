# Freehand's native desktop shell

A Tauri 2 window around the Freehand browser interface. The shell has no agent logic: it resolves a
`freehand` CLI, asks it for the background server with

```sh
freehand web --background --json
```

and loads the address that command prints. The server outlives the window; closing the app leaves
running turns running, and the next start reuses them through the CLI's own `$FREEHAND_HOME/web.json`.

## Build and test

```bash
# From the repository root, after installing the platform prerequisites below:
cargo build --locked --bin freehand
FREEHAND_BIN="$PWD/target/debug/freehand" cargo run --locked --manifest-path crates/freehand-desktop/Cargo.toml
cargo test --locked --manifest-path crates/freehand-desktop/Cargo.toml

# Only needed to produce distribution installers:
cargo install tauri-cli --version 2.13.0 --locked
sh crates/freehand-desktop/scripts/package.sh
```

The crate is its own Cargo workspace (`[workspace]` in its manifest), so the CLI workspace does not
gain Tauri's system dependencies and `cargo test` there is unaffected. Edition 2024 and Rust 1.98.1+ are required.

### Native smoke

The smoke mode is a separate app instance with a temporary user-data folder: it loads the page,
checks that the bridge answers, prints one JSON line, and exits. The fixture below starts a
synthetic daemon; the same command with `FREEHAND_BIN="$PWD/../../target/debug/freehand"` proves the
real page.

```sh
state=$(mktemp -d)
FREEHAND_DESKTOP_SMOKE=1 \
FREEHAND_FIXTURE_STATE="$state" \
FREEHAND_BIN="$PWD/tests/fixtures/fake-freehand" \
cargo run
```

A passing run prints a line with `"page":true`, `"ready":true`, `"bridge":"function"`, and an `ipc`
object whose `done` is `true`, then exits 0. `FREEHAND_DESKTOP_SMOKE` never opens a dialog and skips
the single-instance lock.

## What the shell adds to the page

The page's `window.freehandDesktop` surface is injected as an initialization script and implemented
in Rust; the script only marshals arguments. Supported: `pickFolder`, `lastFolder`,
`rememberFolder`, `setShortcuts`, `saveAs`, `restartService`, `saveUIState`, `ackUIState`,
`attention`, `focus`, `checkUpdates`, `notify`, `pathFor`, `dropFile`, `onDrop`, `openPreview`,
`onCommand` and the main-frame `hashchange` session listener.

The application menu mirrors the Electron one: File (New Session, Open Folder, Go Anywhere,
Settings), Edit (native roles and find), View (workbench panels, sidebar, reload, zoom, fullscreen,
developer tools in debug builds), Window and Help (Service Health). Menu clicks evaluate a small
`__freehandEmit` call in the page, so the page keeps its own command handling.

State lives beside the app in `state.json` (selected folder, window bounds, last session hash,
chosen CLI, shortcut overrides); `draft-recovery.json` is the last-mile write-ahead copy used while
the service is unavailable. Both are private to the account; recovery is written atomically.

## Trust boundary

- The CLI's address must be `http://127.0.0.1:<port>/?token=…`; anything else is rejected before a
  window or request exists.
- The main window navigates only within the service's exact origin. Every other `http(s)`
  navigation or new-window request opens in the default browser; other schemes are dropped.
- The Workbench Dev preview opens in a separate native webview labelled `preview`, never in the
  main frame. That view admits only localhost/127.0.0.1 URLs on a port other than the service's;
  it has no initialization script and no capability. Every main-window command additionally
  checks the calling window label and exact service origin, so a preview page cannot invoke the
  bridge even if it reaches the same process. `dropFile` reads only paths recorded by the last
  native drop. The checks are independent.
- The loopback HTTP client only connects to 127.0.0.1; it never follows a redirect or leaves the
  loopback interface. Server calls carry the token from the address's query.
- `ready`/`untrusted` failures fail closed: no window state, folder or recovery change is made.

## Background server lifecycle

The heartbeat every 60 seconds calls `GET /api/ping` with the bearer token. Two missed beats, or a
`stale` server that reports `busy: false`, triggers a single restart. A stale server that is still
busy stays in place and the page is told the update waits for running tasks. Restart suspends the
page (save draft, flush storage, inert), optionally stops the old server with `POST /api/shutdown`,
starts/reuses through the CLI, replays `draft-recovery.json` with `POST /api/workbench/state`, and
navigates back to the same session hash. Concurrent restart requests join the one in flight.

## Platform requirements

- **macOS**: Xcode command-line tools; native smoke needs a logged-in GUI session (it starts a real
  window, hidden). Tauri 2.13 supports macOS 10.15+; the runner used here was macOS 27 arm64.
- **Linux x64**: Rust 1.98.1 or later and the Tauri build dependencies
  `libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev
  build-essential pkg-config` (Ubuntu 24.04 names). Tauri's own Linux prerequisites apply.
- Native Windows is not supported.

## Updates, packaging and the CLI

`src/updates.rs` is the ported release lifecycle: public GitHub discovery, preview/stable
selection, the manual installer link for unsigned macOS and non-AppImage Linux builds, draft
saving, the busy guard and service recovery. `src/update_host.rs` supplies its Tauri dialogs,
browser opener, loopback service calls and draft flush.

Installers and update metadata come from [FreeHand-rs Releases](https://github.com/spgsroot/FreeHand-rs/releases),
not the upstream Electron releases.

A signed macOS build and a Linux AppImage use `tauri-plugin-updater` when the build embeds a
minisign public key in `FREEHAND_UPDATER_PUBKEY`. The engine fetches `latest.json` from the pinned
release tag, selects the bundle for the running target, requires the exact versioned release asset
URL, verifies the signature and signed version before download and again before install, then
flushes drafts, stops the guarded daemon, installs and restarts. Unsigned macOS previews and
non-AppImage Linux packages remain manual: they open the matching official installer and never
claim in-place installation. A missing key leaves the whole engine absent.

`scripts/package.sh` builds the root Rust `freehand` binary, checks it with an isolated
`FREEHAND_HOME`, stages it at the resource path the resolver expects
(`Resources/freehand/freehand` on macOS and the equivalent Linux resource directory), then runs
`cargo tauri build`. Signed updater artifacts use Tauri CLI 2.13+ so their trusted comment
carries the release version. With an updater signing key it enables `createUpdaterArtifacts`,
renames the signed bundle with `scripts/updater-assets.sh`, and stages the exact names with
`scripts/stage-native.sh`. `FREEHAND_UPDATE_CHANNEL` and `FREEHAND_MAC_SIGNED` are compiled
into the app for the release workflow; they default to `preview` and `false`. macOS signing and
notarization use Tauri's `APPLE_*` environment variables; an unsigned preview is built with
`--no-sign`.

The `native-release` Rust tool in `tools/native-release` verifies the five installers, the four
native CLI archives and their SHA-256 manifest. It validates updater signatures and signed
versions, writes `latest.json` and `SHA256SUMS-native.txt`, and creates one draft release.

- **Signing and publishing are unverified here.** No real Developer ID, notarization or updater
  signing credential was used, and no live draft was created. The workflow stages exactly one
  draft from the merged matrix.
- **The daemon contract is the CLI's**: the shell consumes the one-line JSON and the three API
  routes above; `web.json`, idle shutdown, build replacement and logs remain in the CLI.

## Known gaps

- Notifications use `tauri-plugin-notification`; a click focuses the window and routes to the
  session carried in the notification's `extra` payload. The plugin decides whether a platform
  reports taps; no custom Electron notice card or sound is ported.
- Native Tauri drops replace HTML5 drops in the desktop window; a regular browser keeps its
  HTML5 path. The desktop bridge's drop adapter receives only paths authorized by the native
  event, reconstructs the files the page already attaches, and sets their `path` for synchronous
  `pathFor`. Text and image contents are read through `dropFile` (capped at 4 MB); binary files
  stay path-only. `thumbnailFor` is not ported, so local file cards have no system preview.
  Shift-drop path insertion depends on the app seeing Shift before the drop; a drag begun with
  Shift held in Finder may attach normally instead.
- The Electron development protocol that serves current UI files while a busy older service is
  running is not ported; Tauri has no HTTP interception hook. Development uses the native
  `target/debug/freehand` and a service restart.
- Tauri's navigation hook is frame-agnostic (wry's macOS navigation delegate fires for iframes
  too), while Electron's `will-navigate` is main-frame only. The main guard therefore admits only
  the exact service origin; Dev preview moved to a separate native `preview` view with loopback
  navigation and no IPC capability. The page's "Open in browser" button still uses the
  new-window handler.
- Only a debug unsigned bundle was exercised locally; release-profile DMG/AppImage/deb/rpm,
  real updater signatures, and a live draft are unverified.
- Linux deb/rpm installs remain manual and fall back to the AppImage download because only the
  `APPIMAGE` marker is detected.
- Interactive menus, dialogs, focus/badge and the restart-free replacement path are verified by
  compilation and unit tests, not by an automated GUI click-through.

## Files

- `src/cli.rs` — executable resolution (`FREEHAND_BIN`, development `target/{debug,release}`,
  bundled, remembered). No `.venv`, PATH or Python fallback.
- `src/service.rs` — the CLI JSON contract, one-line JSON parse/validation, loopback HTTP client,
  ping/shutdown/recovery replay.
- `src/origin.rs`, `src/trust.rs` — exact-origin parsing and the per-command caller check.
- `src/state.rs`, `src/recovery.rs` — app state and the private write-ahead recovery file.
- `src/shortcuts.rs`, `src/menu.rs` — shortcut validation, accelerator conversion and the menu.
- `src/app.rs` — startup recovery, window, single-instance focus, heartbeat and restart.
- `src/updates.rs`, `src/update_host.rs` — release discovery/lifecycle and its Tauri boundaries.
- `src/commands.rs` — privileged IPC commands and their trust checks.
- `src/bridge.rs` — the initialization script.
- `scripts/package.sh`, `scripts/updater-assets.sh`, `scripts/stage-native.sh` — root CLI
  staging, versioned updater assets and the exact per-platform release layout.
- `tools/native-release/` — Rust matrix verification, update manifest, checksums and draft
  publishing.
- `tests/fixture.rs`, `tests/fixtures/` — synthetic CLI/daemon lifecycle proof.
- `tests/updater_signature.rs` — throwaway-key localhost proof of valid, tampered and
  version-mismatched updater signatures with the Tauri updater plugin.
