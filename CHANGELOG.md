# Changelog

All notable changes to Freehand are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- The Rust CLI can start and reuse the local web daemon and export saved sessions as Markdown or HTML.
- The Rust CLI can run a prompt with `--print` or open an interactive session and continue a saved conversation.
- The Rust CLI accepts per-run provider and model flags and can fork a saved conversation.
- The Rust terminal offers slash completion and commands to manage sessions, models, effort, usage and exports.
- The native terminal can inspect, undo and rewind changes, edit context, and apply theme and reasoning settings.
- The Rust CLI manages ChatGPT sign-ins and saved API keys, and lists models or syncs the model catalog.
- The Rust `freehand skills` command lists personal skills and includes project skills only for trusted folders.
- The Rust CLI removes saved sessions, checks the local environment, reclaims profile space, and reports token usage.
- Native CLI packages have verified checksums. `freehand update` upgrades installed binaries without replacing
  a working installation on failure.
- The Rust CLI runs staged Responses, Chat Completions, and Anthropic benchmark sessions without a Python runtime.
- The native web server serves the workbench page and reads sessions, settings, and drafts from the same profile.
  Draft changes are saved in revision order across tabs.
- The Rust CLI manages MCP servers in the profile and can list their tools and call them over stdio or HTTP.
- The native web server previews linked files and serves HTML previews on a separate local origin.
- The native web interface renders Markdown, code, diffs, and file icons with Rust and WebAssembly.
- Native web settings save preferences, connection profiles and endpoint keys, and report health and model metadata.
- The native browser can manage sign-ins, discover connection models, and edit skills.
- The native workbench runs project scripts, promotes workspaces, saves files without overwriting existing copies,
  and supports local and confirmed remote Git operations.
- The native workbench draws Usage, Workspaces, Trash, Activity, Web preview, Context, command limits and About in
  Rust, and the Rust shell owns the page shortcuts, appearance and draft-storage status.
- The native Models settings add, sign in to, edit and remove saved connections in Rust, and the workbench
  service answers its Usage, Activity, Workspace, Trash, restore and cleanup requests.
- Advanced connection settings edit per-model overrides, processing tiers and available models with catalog limits;
  Activity shows the working step, Usage keeps both note languages, and diagnostics redact the home folder.
- A native desktop drop attaches each file once; holding Shift inserts its path without reading its contents.
- The native web server creates sessions after a trust decision, streams and interrupts turns, and reloads history.
- The native web workbench runs integrated shells in a PTY and renders their output with Rust and WebAssembly.
- The native web page uses Rust and WebAssembly for its composer, saved UI state, and conversation timeline.
- The native model picker uses bundled brand icons without requesting them from a remote service.
- Native web conversations can queue a message, take it back by ID, and display stored and queued attachments.
- The native CLI and web service share the per-session lock, preventing two processes from editing one transcript.
- Native web conversations record file changes per turn and can rewind the conversation, the files, or both.
- Native terminal and headless sessions preserve replies and Bash output in Markdown and HTML exports.
- Native turns retry recoverable provider failures, show backoff in the terminal and browser, and do not rerun tools.
- Model discovery keeps the ChatGPT sign-in token on the default OpenAI endpoint.
- Native turns use ChatGPT sign-ins on the official endpoint, support the official Copilot runtime, and can compact
  context when enabled without losing the original transcript.
- Rust benchmark runs preserve Bash output paths and exit status in the session journal.
- The Tauri desktop app bundles the Rust service and supports signed updates for macOS and Linux AppImage.
- Terminal `/resume` keeps the run's `--model` and `--effort` overrides without changing the saved session settings.
- Native web conversations render replies, tools and timeline entries in Rust, and support rename, archive, branch,
  context, session configuration, shared shell output, and discovery of models, files and MCP tools.
- Native web turns can steer a running Responses WebSocket turn, or queue the message when steering is unavailable.
- Native desktop drops preserve local file paths, and system notifications can reopen the originating session.
- The native release checks and packages CLI and desktop artifacts together; release creation remains manual.
- Native `freehand trace` rebuilds recorded requests, and `freehand check` verifies a configured provider.
- Native web settings apply between turns, and enabled follow-up suggestions can be cancelled.
- Native CLI and web sessions run profile hooks, including Bash refusal and turn completion.
- Native terminal and web conversations can generate a title without overwriting a manual rename.
- The Tauri app opens local development previews in a separate window without Freehand commands.
- Browser language selection, splash, welcome motion, and editor interactions use Rust and WebAssembly.
- Native terminal and web model changes preserve conversation history when a gateway switches provider APIs.
- The native browser can sign in to Copilot through the official runtime and list its available models.
- The native browser starts worktree sessions on the selected branch and base without switching the source checkout.
- The native terminal supports Vim input, mouse selection, scrollback, and automatic themes.

### Fixed
- Native provider HTTP calls and model discovery honor additional CA certificates from `SSL_CERT_FILE`.
- Responses WebSockets use configured HTTP proxies and bracket IPv6 destinations in CONNECT requests.
- MCP ignores non-object JSON diagnostics on standard output while continuing to read valid protocol replies.
- MCP tool discovery rejects cyclic or incomplete pagination instead of returning a partial list.
- Persistent MCP servers use short socket paths when a profile path exceeds the Unix filesystem byte limit.
- Markdown exports close interrupted command blocks so later messages and usage totals remain readable.
- Malformed session metadata does not prevent other saved conversations from being listed.
- Integrated terminals release both PTY descriptors when setup fails before the shell starts.
- MCP reports a transport error when a server closes standard output while its process remains alive.
- Browser pull request links preserve branch names containing URL-special characters such as `#` and `%`.
- Saving a session image preserves existing attachments when earlier image files have been removed.
- Git file completion preserves filenames containing quotes, backslashes, tabs, and newlines.
- MCP HTTP calls return completed results and errors without waiting for an event stream to close.
- Escape closes the browser's Find bar, drawers, and menus before stopping a running turn.
- Finishing a turn releases its session lock even while a subprocess is starting.
- Background Changes refreshes no longer prevent the model context drawer from opening.
- The CLI installer and CLI and desktop update checks use the FreeHand-rs release feed, not the upstream feed.

### Removed
- The Python application package and Electron desktop app are replaced by the native CLI and Tauri app.
  Existing profiles do not need to be moved.

## [0.1.2] - 2026-12-04

### Added
- HTML files render in an isolated local preview with relative assets and a source toggle. File menus offer explicit
  browser/editor actions by type, plus download, copy path, and Finder reveal on macOS.
- Experimental GitHub Copilot sign-in and model support through the optional official SDK, with device-code login
  in the terminal and browser, while Freehand retains its tool loop and editable transcript (#36).
- Custom connections pre-fill model limits from an offline, bundled models.dev catalog when choosing or typing a
  model ID. Automatic limits are saved per model; manual overrides stay intact. `freehand models --sync` also
  refreshes output limits and capabilities (#47).
- Linux x86_64 RPM desktop packages for installation with dnf on Fedora, built and published alongside AppImage and deb.
- Optional Responses processing tiers in Settings → Models, with connection defaults and per-model overrides;
  explicitly selected tiers are forwarded unchanged, while an unset tier leaves requests unchanged (#32).

### Upgrade notes
- Desktop users on 0.1.0 or 0.1.1 must install 0.1.2 manually once. Updating the standalone CLI does not update
  the desktop application or its bundled CLI. Unsigned macOS previews require manual installation.

### Fixed
- Fresh installations keep the Anthropic SDK on the supported 1.x line so API-key authentication retains
  the `x-api-key` header required by compatible endpoints.
- Chat Completions normalizes malformed and alternate image blocks on send without rewriting the transcript;
  unusable images become text notes, and explicit 422 content-schema rejections can restore a pending edit (#70).
- OpenAI-compatible Chat and Responses HTTP requests identify themselves as `freehand/<version>` instead of
  Python urllib, avoiding User-Agent-based rejections by gateways such as Cloudflare (#85).
- Undo and file restores check the full restore plan before touching files, refusing to remove or overwrite nested
  Git repositories and keeping checkpoints. Terminal and browser messages explain the blocked path, rewind previews
  disable unsafe file restores, and unrelated files can still be restored individually (#59).
- Web and desktop branch pickers show every local branch in a scrollable, searchable list, including older branches
  such as `main`, for both switching branches and choosing a new worktree base.
- Model discovery in the CLI and terminal/web pickers uses safe error messages instead of raw service responses;
  CLI discovery requests use a short timeout, while a ChatGPT sign-in refresh keeps its normal one so that a slow
  refresh is not cut short by the model-list timeout (#43, #97).
- Terminal image attachments in WSL accept Windows drive and UNC paths from drag-and-drop or pasted text,
  preserving literal backslashes and using `wslpath` for mount translation.
- Saving a new connection or changing its endpoint or credentials checks its model list in the background,
  with a short timeout, safe error details and a retryable inline result; failed checks never undo the save (#44).
- Restore the previous transcript without retrying when a gateway rejects an edit for mismatched tool calls and
  results inside a successful HTTP response.
- Anthropic sessions convert path-based image blocks to API-ready images on send, including inside tool results;
  unreadable or unsupported files become text notes without rewriting the transcript. Image recovery also handles 422.
- `max_turns` applies per run or user message instead of across the whole session, so long-running headless sessions
  can keep resuming without exhausting a lifetime limit. Session turn numbers and usage totals stay cumulative (#37).
- Web and desktop model pickers filter recent and favorite models by the conversation's connection. Switching
  connections clears stale model lists and unsent model picks without changing existing conversations' endpoints.
- The macOS desktop app uses the system CA file by default, so OpenRouter model lists and ChatGPT sign-in no longer
  require a Homebrew certificate file (#69).
- The READMEs list the deb and rpm Linux installers next to the AppImage, matching what releases publish.
- Desktop updates explicitly discover preview/stable releases, retain postponed downloads, and validate macOS updates
  before stopping the local service. Unsigned Mac previews offer the matching official installer instead.
- Desktop publishing joins all native builds into one verified release draft with both Mac architectures in the update
  manifest, Linux AppImage/deb/RPM entries and desktop checksums, without overwriting existing releases.
- After a desktop update, a busy older background service is replaced automatically once idle, preserving drafts
  and the selected conversation instead of silently continuing to run the old build (#45).
- Make `freehand gc` clean up sessions by time spent in Trash. Legacy entries use their modification time (#116).
- Copilot's Auto model and models without reasoning-effort support no longer fail when a reasoning level is set.
- Copilot streaming now marks completed output items, so the live connectivity check recognizes successful turns.
- Copilot tool turns no longer intermittently fail in the terminal after a successful response when the SDK's
  one-turn limit notification arrives before Freehand finishes handing off the tools (#86).

### Documentation
- Credit pi-mono (MIT, Earendil Inc.) for the context compaction that `src/freehand/runtime/compaction.py` adapts from
  it, in `THIRD_PARTY_NOTICES.md` and the file header.
- The READMEs now say that automatic compaction is optional and off by default, and how to turn it on.

## [0.1.1] - 2026-12-03

### Added
- README translations in Japanese, Korean, French and Spanish, next to the existing Simplified Chinese one. The English
  README remains the reference.
- PyPI package `freehand-ai` installation instructions and badge in the READMEs.

### Changed
- Fake API servers used by offline tests close promptly instead of waiting for the default half-second server poll.
- CI separates cross-platform core tests from sharded browser tests, gives documentation-only changes a quick path,
  reports one required result, and avoids rerunning the full suite during desktop packaging.

### Fixed
- Linux deb packaging supplies the required project homepage and maintainer metadata.
- Updating the background server tolerates an incomplete HTTP response from the exiting older process.
- Office attachments (`.docx`, `.xlsx`, `.pptx`) are no longer mistaken for text files; the desktop app sends their
  local file references. Failed or unsupported attachments stay visible and must be removed or reattached before
  sending.
- macOS CI preserves Chrome's application bundle and verifies renderer startup before running browser tests.
- CI routes imported and renamed browser fixtures to jobs with Chrome and math fonts, and diagnoses stalled tests.
- Terminal `/theme auto` follows appearance notifications where supported, and running it again rechecks the background.
  Theme changes repaint the conversation without losing the input draft or scroll position.
- Web settings now apply notification preference updates as soon as saving completes, even if Settings is closed before
  the request finishes.

## [0.1.0] - 2026-12-01

The first public release.

### Added
- An agent harness that leaves the decisions to the model: a runtime description of about 200 words, one `bash` tool
  whose timeout the model sets, and a transcript (`transcript.json`) the model edits to manage its own context. The
  model sees its context size, tokens, cost and elapsed time after every turn.
- Providers: ChatGPT sign-in (Plus or Pro), OpenAI, Anthropic, and OpenAI-compatible services and gateways, with
  presets for OpenRouter, Gemini, DeepSeek, Kimi, Qwen, Z.ai, MiniMax, xAI, Groq and Mistral; `freehand check` tests
  any of them.
- A terminal interface: streaming Markdown, interrupt and steering, sessions and resume, per-turn undo, model
  switching, cost and context display, and HTML export.
- Headless runs (`freehand -p`) with activity on stderr and the final summary on stdout.
- `freehand web`: the same sessions in a browser, with a workbench for files, changes, Git, worktrees, a terminal,
  bundled model brand icons, streamed reply images, and a web preview.
- A beta desktop app (Electron, identifier `com.microsoft.freehand`) around the browser interface, built from source
  (macOS Apple Silicon/Intel and Linux x64; Node 22.12 or later; native Windows coming soon).
- Skills, your own slash commands, `freehand mcp` for MCP servers reached from bash, and a `pre_bash` hook that can
  refuse a command.
- Folder trust: `AGENTS.md`, `CLAUDE.md` and project skills are loaded only in a folder you have trusted.
- Progress updates (on by default in interactive sessions, off in headless runs), optional fixed-threshold context
  compaction and optional next-question suggestions (off by default).
- Installation from GitHub source via `install.sh` and `freehand update` while PyPI publication is pending.
- English and Simplified Chinese READMEs (`README.md`, `README.zh-CN.md`) and third-party license notices
  (`THIRD_PARTY_NOTICES.md`).

### Security
- Freehand has no sandbox and no approval prompt: commands run with your permissions. See the
  [security model](docs/security.md), and [docs/container.md](docs/container.md) to run it in a container.
- Shared macOS/Linux tests, browser tests, Python 3.9 runtime checks, install checks, pinned workflow actions and
  desktop dependency audits gate PyPI and desktop releases.
