//! Real Chrome acceptance for the Rust Settings controller: its sections, scopes, MCP drafts and confirmations,
//! provider connections, and a failed load that the retry repairs.
//!
//! The model is the scripted localhost Responses provider; Chrome uses a temporary profile, so no real
//! profile, credential or model API is involved.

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

#[test]
fn real_chrome_settings_uses_the_rust_controller() {
    let Some(browser) = chrome::chrome_or_skip("native settings") else {
        return;
    };
    let root = tempfile::Builder::new()
        .prefix("freehand-native-settings-")
        .tempdir()
        .expect("a temporary profile");
    let home = root.path().join("home");
    let project = root.path().join("project");
    fs::create_dir_all(&home).expect("home");
    fs::create_dir_all(&project).expect("project");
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
            "progress_updates": true,
            "mcp_servers": {"files": {"command": "npx", "args": ["-y", "fixture-mcp"]}},
        })
        .to_string(),
    )
    .expect("config");
    let server = NativeServer::start(&home, &project);
    let mut page = Chrome::launch(&browser).expect("launch Chrome");
    page.navigate(&server.url).expect("navigate");
    page.wait_for(
        "Boolean(window.freehandWasm?.ready && window.freehandComposer && view.overview)",
        TURN,
    )
    .expect("the packaged settings controller");

    // A canned turn gives the page a conversation; the progress scope can then mean "this conversation".
    page.enter_text("settings fixture", false).expect("type");
    page.key("Enter", 0).expect("send");
    if page
        .wait_for(
            "Boolean(document.querySelector('dialog[open] .trust-folder'))",
            Duration::from_secs(4),
        )
        .is_ok()
    {
        page.click("dialog[open] .choices button:first-child")
            .expect("trust");
    }
    page.wait_for("Boolean(view.session)", WAIT)
        .expect("the session");
    // The session is set before its first turn starts; wait for the scripted answer instead of a
    // state that is still the idle one from opening the session.
    page.wait_for(
        "document.querySelector('.say')?.textContent.includes('ok') && !view.state?.busy",
        TURN,
    )
    .expect("the fixture turn finished");
    let session = page
        .eval("view.session")
        .expect("session id")
        .as_str()
        .expect("a session id")
        .to_owned();

    // Record what the controller asks the server, and let a test make the settings load fail.
    page.eval(
        r#"(() => {
  window.__settingsCalls = [];
  const realFetch = window.__realFetch || window.fetch.bind(window);
  window.__realFetch = realFetch;
  window.fetch = (url, init = {}) => {
    const method = (init.method || "GET").toUpperCase();
    window.__settingsCalls.push([String(url), method, init.body || null]);
    if (window.__failSettings && String(url).startsWith("/api/settings") && method === "GET") {
      return Promise.resolve(new Response(JSON.stringify({ error: "Settings fixture failure" }), {
        status: 500, headers: { "Content-Type": "application/json" } }));
    }
    return realFetch(url, init);
  };
})()"#,
    )
    .expect("the fetch fixture");

    // Real opening from the sidebar gear, then switching through its sections.
    page.click("#settings").expect("open settings");
    page.wait_for(
        "Boolean(document.querySelector('dialog.settings[open] .pane[data-tab=\"defaults\"] \
          .progress-setting .switch'))",
        WAIT,
    )
    .expect("the General page");
    let labels = page
        .eval("[...document.querySelectorAll('dialog.settings nav button')].map((b) => b.textContent)")
        .expect("section labels");
    let labels: Vec<String> = serde_json::from_value(labels).expect("labels");
    assert_eq!(
        labels,
        [
            "General",
            "Appearance",
            "Shortcuts",
            "Models",
            "Context",
            "MCP servers",
            "Skills",
            "Usage",
            "Workspaces",
            "Trash",
            "About",
        ]
    );

    // A question stacks over Settings; Escape cancels only the question and leaves Settings in place.
    page.eval("void confirmDialog('Stacked test', 'Cancel only this question', 'OK'); true")
        .expect("stack a question over settings");
    page.wait_for(
        "document.querySelectorAll('dialog[open]').length === 2 \
          && Boolean(document.querySelector('dialog.stacked[open]'))",
        WAIT,
    )
    .expect("the stacked question");
    page.key("Escape", 0).expect("cancel the stacked question");
    page.wait_for(
        "document.querySelectorAll('dialog[open]').length === 1 \
          && document.getElementById('dialog').open \
          && document.getElementById('dialog').classList.contains('settings')",
        WAIT,
    )
    .expect("Settings stayed after the stacked cancel");

    // The current-conversation scope writes the session's config; new-conversation defaults follow it.
    page.eval("window.__settingsCalls = []")
        .expect("clear calls");
    page.click(".progress-setting .switch")
        .expect("toggle progress");
    page.wait_for(
        &format!(
            "window.__settingsCalls.some(([url, method]) => method === 'POST' \
              && url === '/api/sessions/{session}/config')"
        ),
        WAIT,
    )
    .expect("the session config write");
    page.wait_for(
        "!document.querySelector('.progress-setting .switch').disabled",
        WAIT,
    )
    .expect("the session config answered");
    let body = page
        .eval(
            "JSON.parse(window.__settingsCalls.find(([url, method]) => method === 'POST' \
              && url.startsWith('/api/sessions/'))[2])",
        )
        .expect("the session config body");
    assert_eq!(body["key"], "progress_updates");
    assert_eq!(body["value"], false);
    let defaults = page
        .eval(
            "fetch('/api/settings').then((r) => r.json()).then((data) => data.values.progress_updates)",
        )
        .expect("profile defaults");
    assert_eq!(
        defaults, false,
        "the session choice also updates the new-conversation defaults"
    );

    // Reopening reloads the profile defaults, now off. The defaults scope then writes /api/settings and
    // turns the same value back on.
    page.click(".settings-close").expect("close settings");
    page.wait_for("!document.querySelector('dialog.settings[open]')", WAIT)
        .expect("the closed dialog");
    page.click("#settings").expect("open settings again");
    page.wait_for(
        "Boolean(document.querySelector('dialog.settings[open] .progress-setting .switch'))",
        WAIT,
    )
    .expect("the reloaded General page");
    page.eval(
        r#"(() => {
  const scope = document.querySelector('[data-settings-scope="progress_updates"]');
  scope.value = "defaults";
  scope.dispatchEvent(new Event("change", { bubbles: true }));
})()"#,
    )
    .expect("choose the defaults scope");
    page.wait_for(
        "document.querySelector('[data-settings-scope=\"progress_updates\"]').value === 'defaults' \
          && document.querySelector('.progress-setting .switch').getAttribute('aria-checked') === 'false'",
        WAIT,
    )
    .expect("the defaults scope");
    page.eval("window.__settingsCalls = []")
        .expect("clear calls");
    page.click(".progress-setting .switch")
        .expect("toggle the default");
    page.wait_for(
        "window.__settingsCalls.some(([url, method]) => method === 'POST' && url === '/api/settings')",
        WAIT,
    )
    .expect("the settings write");
    page.wait_for(
        "!document.querySelector('.progress-setting .switch').disabled",
        WAIT,
    )
    .expect("the settings answered");
    let body = page
        .eval(
            "JSON.parse(window.__settingsCalls.find(([url, method]) => method === 'POST' \
              && url === '/api/settings')[2])",
        )
        .expect("the settings body");
    assert_eq!(body["key"], "progress_updates");
    assert_eq!(body["value"], true);
    let defaults = page
        .eval(
            "fetch('/api/settings').then((r) => r.json()).then((data) => data.values.progress_updates)",
        )
        .expect("profile defaults");
    assert_eq!(defaults, true, "the profile default is saved");

    // MCP: a draft survives a section switch, and Remove asks in place before it deletes.
    page.click("button[data-settings-tab=\"mcp\"]")
        .expect("open MCP");
    page.wait_for(
        "Boolean(document.querySelector('[data-settings-ask=\"mcp:files\"]'))",
        WAIT,
    )
    .expect("the fixture server row");
    page.click("input[data-mcp-field=\"name\"]")
        .expect("focus name");
    page.insert_text("draft-server").expect("type name");
    page.click("input[data-mcp-field=\"target\"]")
        .expect("focus target");
    page.insert_text("npx -y draft-mcp").expect("type target");
    page.click("button[data-settings-tab=\"defaults\"]")
        .expect("leave MCP");
    page.click("button[data-settings-tab=\"mcp\"]")
        .expect("return to MCP");
    page.wait_for(
        "document.querySelector('input[data-mcp-field=\"name\"]')?.value === 'draft-server' \
          && document.querySelector('input[data-mcp-field=\"target\"]')?.value === 'npx -y draft-mcp'",
        WAIT,
    )
    .expect("the MCP draft");
    page.click("[data-settings-ask=\"mcp:files\"]")
        .expect("ask Remove");
    page.wait_for(
        "Boolean(document.querySelector('[data-settings-confirm=\"remove:files\"]'))",
        WAIT,
    )
    .expect("the in-place question");
    page.click("[data-settings-cancel]").expect("cancel Remove");
    page.wait_for(
        "Boolean(document.querySelector('[data-settings-ask=\"mcp:files\"]')) \
          && !document.querySelector('[data-settings-confirm=\"remove:files\"]')",
        WAIT,
    )
    .expect("the row returns");
    page.eval("window.__settingsCalls = []")
        .expect("clear calls");
    page.click("[data-settings-ask=\"mcp:files\"]")
        .expect("ask Remove again");
    page.wait_for(
        "Boolean(document.querySelector('[data-settings-confirm=\"remove:files\"]'))",
        WAIT,
    )
    .expect("the question again");
    page.click("[data-settings-confirm=\"remove:files\"]")
        .expect("Remove");
    page.wait_for(
        "!document.querySelector('[data-settings-ask=\"mcp:files\"]')",
        TURN,
    )
    .expect("the server removed");
    assert!(
        page.eval(
            "window.__settingsCalls.some(([url, method]) => method === 'POST' && url === '/api/mcp')",
        )
        .expect("the MCP call")
        .as_bool()
        .unwrap_or(false)
    );

    // Appearance and Shortcuts are workbench pages drawn into the same dialog from Rust.
    page.click("button[data-settings-tab=\"appearance\"]")
        .expect("Appearance");
    page.wait_for(
        "Boolean(document.querySelector('.pane [data-appearance=\"font\"]'))",
        WAIT,
    )
    .expect("the Rust appearance controls");
    page.click("button[data-settings-tab=\"shortcuts\"]")
        .expect("Shortcuts");
    page.wait_for(
        "Boolean(document.querySelector('.pane [data-shortcut]'))",
        WAIT,
    )
    .expect("the Rust shortcut rows");
    page.click("button[data-settings-tab=\"account\"]")
        .expect("Models");
    page.wait_for(
        "Boolean(document.querySelector('.model-settings .workbench'))",
        WAIT,
    )
    .expect("the provider connections panel");
    page.click(".settings-close").expect("close settings");
    page.wait_for("!document.querySelector('dialog.settings[open]')", WAIT)
        .expect("the closed dialog");

    // A load that fails shows the error and its retry; the retry loads the window.
    page.eval("window.__failSettings = true")
        .expect("fail the next load");
    page.click("#settings").expect("open settings again");
    page.wait_for(
        "Boolean(document.querySelector('dialog.settings[open] .settings-retry'))",
        WAIT,
    )
    .expect("the load error");
    let error = page
        .eval("document.querySelector('.pane[data-tab=\"defaults\"] .lede')?.textContent")
        .expect("the error text");
    assert_eq!(error.as_str(), Some("Settings fixture failure"));
    page.eval("window.__failSettings = false")
        .expect("heal the load");
    page.click(".settings-retry").expect("retry");
    page.wait_for(
        "Boolean(document.querySelector('dialog.settings[open] .progress-setting .switch'))",
        WAIT,
    )
    .expect("the repaired page");
    page.click(".settings-close")
        .expect("close the repaired window");

    // Another base dialog yields to Settings, and Escape closes the window that replaced it.
    page.eval("void askText('Replace me', 'A base dialog'); true")
        .expect("open another base dialog");
    page.wait_for(
        "document.getElementById('dialog').open \
          && !document.getElementById('dialog').classList.contains('settings') \
          && Boolean(document.querySelector('dialog[open] input'))",
        WAIT,
    )
    .expect("the other base dialog");
    page.eval("void openSettings('mcp'); true")
        .expect("switch to Settings");
    page.wait_for(
        "document.getElementById('dialog').open \
          && document.getElementById('dialog').classList.contains('settings') \
          && document.querySelector('.pane')?.dataset.tab === 'mcp' \
          && document.querySelectorAll('dialog[open]').length === 1",
        WAIT,
    )
    .expect("Settings replaced the other dialog");
    page.key("Escape", 0).expect("close Settings with Escape");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("the replaced Settings closed");

    // The preserved `connect` alias opens Models on adding a service.
    page.eval("connect('more')").expect("connect more");
    page.wait_for(
        "Boolean(document.querySelector('dialog.settings[open] .pane[data-tab=\"account\"]'))",
        TURN,
    )
    .expect("Models page");
    page.wait_for(
        "Boolean(document.querySelector('dialog.settings[open] .pane[data-tab=\"account\"] \
          .model-settings .workbench.models-simple'))",
        TURN,
    )
    .expect("Models on adding a connection");
    page.click(".settings-close").expect("close connect");
    assert!(page.exceptions.is_empty(), "{:?}", page.exceptions);
    assert!(page.console_errors.is_empty(), "{:?}", page.console_errors);
}
