//! Real Chrome acceptance for the native workbench panels: Files, Git, Skills data and Terminal
//! choices come from the packaged Rust/Wasm module, driven through actual pointer and key events.
//!
//! The model is the scripted localhost Responses provider; Chrome uses a temporary profile, so no
//! real profile, credential or model API is involved.

#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[path = "support/chrome.rs"]
mod chrome;
#[path = "support/provider.rs"]
mod provider;
#[path = "support/static_server.rs"]
mod static_server;

use chrome::Chrome;
use provider::{Provider, Reply, message, response};

const WAIT: Duration = Duration::from_secs(20);
const TURN: Duration = Duration::from_secs(30);

struct NativeServer {
    child: Child,
    _stdout: BufReader<ChildStdout>,
    url: String,
}

impl NativeServer {
    fn start(home: &Path, project: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_freehand"))
            .env("FREEHAND_HOME", home)
            .env_remove("OPENAI_API_KEY")
            .env_remove("ANTHROPIC_API_KEY")
            .current_dir(project)
            .args(["web", "--json", "--no-open"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the native server");
        let stdout = child.stdout.take().expect("the address pipe");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).expect("the address line");
        if line.trim().is_empty() {
            let _ = child.kill();
            panic!("the native server printed no address");
        }
        let value: Value = serde_json::from_str(line.trim()).expect("one JSON address line");
        let url = value["url"].as_str().expect("the address").to_owned();
        wait_tcp(&url);
        Self {
            child,
            _stdout: reader,
            url,
        }
    }
}

impl Drop for NativeServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_tcp(url: &str) {
    let authority = url
        .split("//")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .expect("an authority in the server URL");
    let (host, port) = authority.rsplit_once(':').expect("a host and port");
    let address = format!("{host}:{port}").parse().expect("a socket address");
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok() {
            return;
        }
        thread::sleep(Duration::from_millis(30));
    }
    panic!("the native server did not listen on {authority}");
}

fn git(project: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(project)
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?}");
}

#[test]
fn real_chrome_workbench_panels_use_rust_choices() {
    let Some(browser) = chrome::chrome_or_skip("native workbench panels") else {
        return;
    };
    let root = tempfile::Builder::new()
        .prefix("freehand-native-workbench-")
        .tempdir()
        .expect("a temporary profile");
    let home = root.path().join("home");
    let project = root.path().join("project");
    fs::create_dir_all(&home).expect("home");
    fs::create_dir_all(project.join("notes")).expect("project");
    fs::write(project.join("alpha.txt"), "one").expect("alpha");
    fs::write(project.join("notes/beta.md"), "two").expect("beta");
    git(&project, &["init", "-q", "--template="]);
    git(
        &project,
        &["config", "user.email", "fixture@example.invalid"],
    );
    git(&project, &["config", "user.name", "Fixture"]);
    git(&project, &["config", "commit.gpgsign", "false"]);
    git(&project, &["config", "core.hooksPath", ".no-hooks"]);
    git(&project, &["add", "."]);
    git(&project, &["commit", "-q", "-m", "baseline"]);
    git(&project, &["branch", "panel-test"]);
    fs::write(project.join("alpha.txt"), "changed").expect("changed");
    fs::write(project.join("gamma.txt"), "new").expect("new");
    let trusted = project.canonicalize().expect("resolved project");
    fs::write(
        home.join("auth.json"),
        json!({"api_keys": {"OPENAI_API_KEY": "sk-fixture-not-real"}}).to_string(),
    )
    .expect("auth");
    let provider = Provider::start(vec![Reply::Response(response(vec![message("ok")]))]);
    fs::write(
        home.join("config.json"),
        json!({
            "provider": "openai-responses", "api_base": provider.url(), "model": "fixture-model",
            "session_titles": "off",
            "projects": {trusted.to_str().expect("project path"): "trusted"},
        })
        .to_string(),
    )
    .expect("config");
    let server = NativeServer::start(&home, &project);
    let mut page = Chrome::launch(&browser).expect("launch Chrome");
    page.navigate(&server.url).expect("navigate");
    page.wait_for(
        "Boolean(window.freehandWasm?.ready && document.querySelector('.workspace-menu') && window.freehandComposer)",
        TURN,
    )
    .expect("the packaged panel choices");

    // Workbench actions need an opened session, not a second check of composer or trust shortcuts.
    assert_eq!(
        page.eval("ensureSession()").expect("open the session"),
        json!(true)
    );
    let started = page
        .eval("api(`/api/sessions/${view.session}/message`, {mode: 'steer', text: 'hello panels'})")
        .expect("start the fixture turn");
    assert_eq!(started["result"], "started");
    page.wait_for(
        "Boolean(view.session) && !view.state?.busy && document.querySelector('.say')?.textContent.includes('ok')",
        TURN,
    )
    .expect("the fixture turn finished");

    // Files: sort/filter and the empty-text decision come from the Rust FilesPanel.
    page.eval("window.freehandWorkbench.open('files')")
        .expect("open files");
    page.wait_for(
        "Boolean(document.querySelector('.file-tree .file-row'))",
        WAIT,
    )
    .expect("the file tree");
    page.click(".wb-filter").expect("focus filter");
    page.insert_text("alpha").expect("type filter");
    page.wait_for(
        "document.querySelectorAll('.file-tree .file-row:not([hidden])').length === 1",
        WAIT,
    )
    .expect("the filtered tree");
    let tree = page
        .eval("document.querySelector('.file-tree').textContent")
        .expect("the tree text");
    assert!(tree.as_str().unwrap_or_default().contains("alpha.txt"));
    page.eval(
        "document.querySelector('.wb-filter').value = ''; \
document.querySelector('.wb-filter').dispatchEvent(new Event('input'))",
    )
    .expect("clear filter");

    // Git: the tab order and row status classes come from the Rust seam.
    page.eval("window.freehandWorkbench.open('git')")
        .expect("open git");
    page.wait_for(
        "Boolean(document.querySelector('.git-content .git-files'))",
        WAIT,
    )
    .expect("the git panel");
    let tabs = page
        .eval("[...document.querySelectorAll('.wb-tabs button')].map((b) => b.textContent)")
        .expect("git tabs");
    let tabs: Vec<String> = serde_json::from_value(tabs).expect("tab labels");
    assert_eq!(
        tabs.iter().take(5).cloned().collect::<Vec<_>>(),
        ["Changes", "History", "Branches", "Remotes", "Worktrees"]
    );
    let files = page
        .eval("document.querySelector('.git-files').textContent")
        .expect("git files");
    assert!(files.as_str().unwrap_or_default().contains("alpha.txt"));
    assert!(
        page.eval("Boolean(document.querySelector('.git-files .git-st'))")
            .expect("git status class")
            .as_bool()
            .unwrap_or(false)
    );
    // Selection and staging run through the Rust Git body.
    page.click("input[aria-label='Select gamma.txt']")
        .expect("select gamma.txt");
    page.wait_for(
        "Boolean(document.querySelector('.git-selection')?.hasAttribute('hidden') === false)",
        WAIT,
    )
    .expect("the selection actions");
    page.click(".git-selection button").expect("stage selected");
    page.wait_for(
        "[...document.querySelectorAll('.git-files .wb-row')].some((row) =>          row.textContent.includes('gamma.txt') && row.querySelector('.git-st')?.textContent === 'A')",
        TURN,
    )
    .unwrap_or_else(|error| {
        let staged = Command::new("git")
            .args(["diff", "--cached", "--name-status"])
            .current_dir(&project)
            .output()
            .expect("inspect the fixture index");
        let notice = page.eval("document.getElementById('toasts').textContent");
        panic!(
            "gamma.txt staged: {error}; index: {:?}; toast: {notice:?}",
            String::from_utf8_lossy(&staged.stdout)
        );
    });
    // History is a Rust tab; a commit row opens its patch in the Rust detail area.
    page.click(".wb-tabs button:nth-child(2)")
        .expect("open history");
    page.wait_for("Boolean(document.querySelector('.commit-row'))", WAIT)
        .expect("the baseline commit");
    page.click(".commit-row").expect("open commit");
    page.wait_for(
        "document.querySelector('.wb-review pre.git-patch')?.textContent.includes('baseline')",
        WAIT,
    )
    .expect("the commit patch");

    // Header and branch menus are Rust-drawn; their rows act through Rust closures.
    page.click(".workspace-menu")
        .expect("open the workspace menu");
    page.wait_for(
        "document.querySelector('.workspace-overview')?.textContent.includes('Git actions…')",
        WAIT,
    )
    .expect("the workspace menu rows");
    assert!(
        page.eval("document.querySelector('.workspace-overview').textContent")
            .expect("menu text")
            .as_str()
            .unwrap_or_default()
            .contains("Project scripts…")
    );
    page.key("Escape", 0).expect("close the workspace menu");
    page.wait_for("!document.querySelector('.workspace-overview')", WAIT)
        .expect("the closed workspace menu");

    page.click(".chip.branch").expect("open the branch menu");
    page.wait_for(
        "Boolean(document.querySelector('.branches-menu .branch-list button'))",
        WAIT,
    )
    .expect("the branch list");
    page.insert_text("panel").expect("filter branches");
    page.wait_for(
        "document.querySelectorAll('.branches-menu .branch-list button').length === 1 \
         && document.querySelector('.branches-menu .branch-list').textContent.includes('panel-test')",
        WAIT,
    )
    .expect("the filtered branch");
    page.key("Escape", 0).expect("close the branch menu");
    page.wait_for("!document.querySelector('.branches-menu')", WAIT)
        .expect("the closed branch menu");

    // Project scripts are edited and stored through the Rust dialog and route.
    page.click(".workspace-menu")
        .expect("open the workspace menu");
    page.wait_for(
        "Boolean(document.querySelector('.workspace-overview .overview-scripts'))",
        WAIT,
    )
    .expect("the scripts row");
    page.click(".workspace-overview .overview-scripts")
        .expect("open the scripts menu");
    page.wait_for(
        "Boolean(document.querySelector('.workspace-scripts button'))",
        WAIT,
    )
    .expect("the scripts menu");
    page.click(".workspace-scripts button")
        .expect("open the scripts editor");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .script-list'))",
        WAIT,
    )
    .expect("the scripts editor");
    page.click("dialog[open] .script-row > input:first-of-type")
        .expect("focus the script name");
    page.insert_text("Dev server").expect("name the script");
    page.click("dialog[open] .script-row > input:nth-of-type(2)")
        .expect("focus the script command");
    page.insert_text("npm run dev").expect("give the command");
    page.click("dialog[open] .row .primary")
        .expect("save scripts");
    page.wait_for(
        "!document.querySelector('dialog[open]') \
         && document.querySelector('#toasts')?.textContent.includes('Scripts saved')",
        WAIT,
    )
    .expect("the saved scripts");
    page.click(".workspace-menu")
        .expect("open the workspace menu again");
    page.wait_for("Boolean(document.querySelector('.overview-scripts'))", WAIT)
        .expect("the scripts row again");
    page.click(".overview-scripts")
        .expect("open the scripts menu again");
    page.wait_for(
        "document.querySelector('.workspace-scripts')?.textContent.includes('Dev server')",
        WAIT,
    )
    .expect("the saved script row");
    page.key("Escape", 0).expect("close the scripts menu");

    // The header's quick Git action asks in a Rust-driven dialog and commits through the route.
    page.click(".workspace-menu")
        .expect("open the workspace menu");
    page.wait_for(
        "Boolean(document.querySelector('.workspace-overview .git-action'))",
        WAIT,
    )
    .expect("the quick Git action");
    page.click(".workspace-overview .git-action")
        .expect("run the quick Git action");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .row .ink'))",
        WAIT,
    )
    .expect("the commit message dialog");
    page.click("dialog[open] .row .ink").expect("commit");
    page.wait_for(
        "document.querySelector('#toasts')?.textContent.includes('Committed')",
        TURN,
    )
    .expect("the committed toast");

    let preview = static_server::StaticServer::start(
        [(
            "/preview".to_owned(),
            static_server::Route::ok(
                "text/html; charset=utf-8",
                b"<script>parent.postMessage('dev-preview-ok', '*')</script>".as_slice(),
            ),
        )]
        .into(),
    );
    page.eval(
        "window.previewOrigin = null; window.addEventListener('message', event => {\
        if (event.data === 'dev-preview-ok') window.previewOrigin = event.origin; });\
        freehandWorkbench.open('preview')",
    )
    .expect("open dev preview");
    page.click(".preview-address")
        .expect("focus preview address");
    page.insert_text(&format!("{}/preview", preview.url()))
        .expect("type preview address");
    page.key("Enter", 0).expect("load dev preview");
    page.wait_for(
        "window.previewOrigin?.startsWith('http://localhost:') &&\
          document.querySelector('.dev-preview')?.contentDocument === null &&\
          !document.querySelector('.dev-preview').sandbox.contains('allow-top-navigation')",
        WAIT,
    )
    .expect("the Dev server loads on the alternate cookie host, without parent access");

    // The new settings pages are drawn by Rust and keep their real controls and text.
    page.eval("freehandWorkbench.open('tasks'); true")
        .expect("open activity");
    page.wait_for(
        "Boolean(document.querySelector('#drawer-body .act-bar'))",
        WAIT,
    )
    .expect("the Rust Activity page");
    page.click(".act-tabs [data-filter=all]")
        .expect("list all Activity rows");
    page.wait_for(
        "[...document.querySelectorAll('.act-card')].some(card => card.dataset.id === view.session)",
        WAIT,
    )
    .expect("the live session renders as a card");
    page.click(".act-tabs [data-filter=running]")
        .expect("filter to running sessions");
    page.wait_for("Boolean(document.querySelector('.act-empty'))", WAIT)
        .expect("the finished session leaves the running list");
    page.click(".act-tabs [data-filter=all]")
        .expect("return to all sessions");
    page.wait_for("Boolean(document.querySelector('.act-card'))", WAIT)
        .expect("the same Activity filter works again");
    page.click("#drawer-close").expect("close activity");
    page.wait_for(
        "!document.querySelector('#drawer[open]') || document.getElementById('drawer').hidden",
        WAIT,
    )
    .expect("activity closed");

    page.eval("freehandWorkbench.open('usage')")
        .expect("open usage");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .usage-overview .usage-stat'))",
        WAIT,
    )
    .expect("the Rust Usage page");
    assert!(
        page.eval("document.querySelector('dialog[open]')?.textContent.includes('Local session estimates')")
            .expect("the English usage note")
            .as_bool()
            .unwrap_or(false)
    );
    page.key("Escape", 0).expect("close usage");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("usage closed");
    page.eval(
        "(() => { const host = document.createElement('div'); host.id = 'zh-usage'; \
document.body.append(host); document.documentElement.lang = 'zh-CN'; \
return freehandWorkbench.render('usage', host); })()",
    )
    .expect("render the Chinese usage note");
    assert!(
        page.eval("document.getElementById('zh-usage')?.textContent.includes('本地会话估算')")
            .expect("the Chinese usage note")
            .as_bool()
            .unwrap_or(false)
    );
    page.eval(
        "document.getElementById('zh-usage').remove(); document.documentElement.lang = 'en'; true",
    )
    .expect("remove the usage probe");

    page.eval("freehandWorkbench.open('workspaces')")
        .expect("open workspaces");
    page.wait_for(
        "document.querySelector('dialog[open]')?.textContent.includes('Space used')",
        WAIT,
    )
    .expect("the Rust Workspaces page");
    page.key("Escape", 0).expect("close workspaces");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("workspaces closed");

    page.eval("freehandWorkbench.open('trash')")
        .expect("open trash");
    page.wait_for(
        "document.querySelector('dialog[open]')?.textContent.includes('Trash is empty')",
        WAIT,
    )
    .expect("the Rust Trash page");
    page.key("Escape", 0).expect("close trash");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("trash closed");

    page.eval("freehandWorkbench.open('appearance')")
        .expect("open appearance");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] [data-theme-choice]'))",
        WAIT,
    )
    .expect("the Rust Appearance page");
    page.key("Escape", 0).expect("close appearance");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("appearance closed");

    page.eval("freehandWorkbench.open('compaction')")
        .expect("open context");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .switch'))",
        WAIT,
    )
    .expect("the Rust Context page");
    page.key("Escape", 0).expect("close context");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("context closed");

    page.eval("freehandWorkbench.open('health')")
        .expect("open about");
    page.wait_for(
        "document.querySelector('dialog[open]')?.textContent.includes('Local service')",
        WAIT,
    )
    .expect("the Rust About page");
    page.key("Escape", 0).expect("close about");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("about closed");

    page.eval("openSettings(); true")
        .expect("open general settings");
    page.wait_for(
        "document.querySelector('dialog[open]')?.textContent.includes('Commands and network')",
        WAIT,
    )
    .expect("the Rust Limits block");
    page.key("Escape", 0).expect("close general settings");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("general settings closed");

    page.eval("openSettings('account'); true")
        .expect("open models");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .models-hero'))",
        WAIT,
    )
    .expect("the Rust Models page");
    assert!(
        page.eval("Boolean(document.querySelector('dialog[open] .model-conn'))")
            .expect("a connection row")
            .as_bool()
            .unwrap_or(false)
    );
    page.click("dialog[open] .model-conn")
        .expect("expand the connection");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .connection-check'))",
        WAIT,
    )
    .expect("the connection details");
    page.eval("document.querySelector('dialog[open] .conn-links .btn').click()")
        .expect("open advanced settings");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .workbench[data-section=models] input'))",
        WAIT,
    )
    .expect("the Rust connection editor");
    assert!(
        page.eval(
            "Boolean([...document.querySelectorAll('dialog[open] select')].find((node) => node.getAttribute('aria-label') === 'Processing tier'))"
        )
        .expect("service tier control")
        .as_bool()
        .unwrap_or(false)
    );
    page.eval("document.querySelector('dialog[open] .override-add .btn').click()")
        .expect("add a model override");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .connection-model-row'))",
        WAIT,
    )
    .expect("the model override row");
    page.eval(
        "(() => { const id = document.querySelector('dialog[open] .connection-model-row [data-model-id]'); \
const context = document.querySelector('dialog[open] .connection-model-row [data-override=context_window]'); \
id.value = 'fixture-model-override'; id.dispatchEvent(new Event('input', {bubbles: true})); \
context.value = '4096'; context.dispatchEvent(new Event('input', {bubbles: true})); return true; })()",
    )
    .expect("fill the override");
    page.eval("document.querySelector('dialog[open] .connection-model-row > .btn').click()")
        .expect("remove the model override");
    page.wait_for(
        "!document.querySelector('dialog[open] .connection-model-row')",
        WAIT,
    )
    .expect("the override row is gone");
    page.eval(
        "(() => { const endpoint = document.querySelector('dialog[open] input[aria-label=Endpoint]'); \
endpoint.value = 'https://example.invalid/v1'; endpoint.dispatchEvent(new Event('input', {bubbles: true})); \
document.querySelector('dialog[open] .load-models').click(); return true; })()",
    )
    .expect("load models after an edit");
    page.wait_for(
        "document.getElementById('toasts').textContent.includes('Save connection changes before loading models')",
        WAIT,
    )
    .expect("the available-models guard");
    page.eval("document.querySelector('dialog[open] .settings-actions .btn').click()")
        .expect("leave advanced settings");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .models-hero'))",
        WAIT,
    )
    .expect("back to models");
    page.key("Escape", 0).expect("close models");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("models closed");

    // An invalid preview address is refused without framing anything.
    page.eval("freehandWorkbench.open('preview')")
        .expect("reopen preview");
    page.wait_for(
        "Boolean(document.querySelector('#drawer-body .preview-address'))",
        WAIT,
    )
    .expect("the preview page");
    page.eval(
        "document.querySelector('.preview-address').value = 'http://localhost:' + location.port;\
document.querySelector('.preview-bar').dispatchEvent(new Event('submit', {cancelable: true}))",
    )
    .expect("submit the refused address");
    page.wait_for(
        "document.querySelector('.preview-problem')?.textContent.includes('different local development port')",
        WAIT,
    )
    .expect("the refused preview address");
    page.click(".panel-toggle")
        .expect("close the preview from the header");
    page.wait_for("document.getElementById('drawer').hidden", WAIT)
        .expect("the header closes an open drawer");
    page.click(".panel-toggle")
        .expect("open the saved side panel");
    page.wait_for("!document.getElementById('drawer').hidden", WAIT)
        .expect("the header opens the drawer again");

    // Terminal: a real tab starts, and its title comes from the Rust panel when it has a name.
    page.eval("window.freehandPanels.terminal.show()")
        .expect("show terminal");
    page.wait_for("!document.getElementById('termdock').hidden", WAIT)
        .expect("the terminal dock");
    page.wait_for("Boolean(document.querySelector('.term-tab'))", TURN)
        .expect("a terminal tab");
    page.eval("document.querySelector('.term-input').focus()")
        .expect("focus terminal");
    page.insert_text("echo panel-ok").expect("type command");
    page.key("Enter", 0).expect("run command");
    page.wait_for(
        "!document.querySelector('.term-status').textContent.startsWith('Loading')",
        TURN,
    )
    .expect("the terminal answered");
    page.wait_for(
        "document.querySelector('.terminal-screen').textContent.includes('panel-ok')",
        TURN,
    )
    .expect("the pty output is drawn");
    // The Rust tab strip closes the last terminal and hides the dock.
    page.click(".term-tab .icon").expect("close the terminal");
    page.wait_for("document.getElementById('termdock').hidden", TURN)
        .expect("the closed dock");
    assert!(page.exceptions.is_empty(), "{:?}", page.exceptions);
    assert!(page.console_errors.is_empty(), "{:?}", page.console_errors);
}
