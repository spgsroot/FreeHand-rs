//! Real Chrome acceptance for the native page: trust and send through actual pointer and key events, the
//! composer's queue and take-back, saved drafts across a fresh browser profile, the timeline, an isolated file
//! preview and a terminal PTY smoke. The model is a scripted localhost Responses server and Chrome runs headless
//! with a temporary profile, so no real profile, credential or model API is touched.
//!
//! Chrome is skipped when it is absent; `FREEHAND_REQUIRE_BROWSER=1` turns that skip into a failure for a required
//! CI gate. `FREEHAND_CHROME` names the executable, as the Python gate does.

#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[path = "support/chrome.rs"]
mod chrome;
#[path = "support/provider.rs"]
mod provider;

use chrome::Chrome;
use provider::{Provider, Reply, message, response};

const WAIT: Duration = Duration::from_secs(15);
const TURN: Duration = Duration::from_secs(30);

struct Fixture {
    _root: tempfile::TempDir,
    server: NativeServer,
}

impl Fixture {
    fn start(provider: &Provider) -> Self {
        let root = tempfile::Builder::new()
            .prefix("freehand-native-browser-")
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
        fs::write(
            home.join("config.json"),
            json!({
                "provider": "openai-responses",
                "api_base": provider.url(),
                "model": "fixture-model",
                "session_titles": "off",
            })
            .to_string(),
        )
        .expect("config");
        fs::write(
            project.join("readme.md"),
            "# Preview fixture\n\nRead only body.\n",
        )
        .expect("readme");
        fs::write(
            project.join("danger.html"),
            "<!doctype html><title>Preview</title><h1>isolated</h1><script>\
parent.postMessage('preview-ran', '*'); try { parent.pwned = true; } catch (error) {}\
window.selfPwned = true;</script>",
        )
        .expect("html");
        let server = NativeServer::start(&home, &project);
        Self {
            _root: root,
            server,
        }
    }
}

struct NativeServer {
    child: Child,
    _stdout: BufReader<ChildStdout>,
    pub url: String,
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
            let status = child.wait().expect("the server status");
            panic!("the native server printed no address ({status})");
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

fn session_row(session: &str) -> String {
    format!("#sessions .row:has([data-menu=\"session:{session}\"]) .name")
}

fn json_string(value: &Value) -> String {
    serde_json::to_string(value).expect("a JSON string")
}

#[test]
fn real_chrome_native_page_acceptance() {
    let Some(chrome) = chrome::chrome_or_skip("native-page browser acceptance") else {
        return;
    };
    let release = Arc::new(AtomicBool::new(false));
    let provider = Provider::start(vec![
        Reply::Gate {
            release: Arc::clone(&release),
            response: response(vec![message("First native reply.")]),
        },
        Reply::Response(response(vec![message("Second native reply.")])),
        Reply::Response(response(vec![message("A separate conversation.")])),
    ]);
    let fixture = Fixture::start(&provider);
    let mut page = Chrome::launch(&chrome).expect("launch Chrome");
    page.navigate(&fixture.server.url).expect("navigate");
    page.wait_for(
        "Boolean(window.freehandWasm && window.freehandWasm.ready && window.freehandComposer \
&& document.getElementById('app'))",
        TURN,
    )
    .expect("the native page did not become ready");
    page.wait_for("Boolean(view.overview)", WAIT)
        .expect("the workspace overview did not load");
    let response = page
        .eval(
            "api('/api/sessions/missing').catch(({message, code, httpStatus}) => ({message, code, httpStatus}))",
        )
        .expect("the missing-session response");
    assert_eq!(
        response,
        json!({"message": "No such session.", "code": "error", "httpStatus": 404})
    );
    let response = page
        .eval("api('http://[').catch(({code}) => code)")
        .expect("the invalid URL rejection");
    assert_eq!(response, "gone");
    page.wait_for(
        "typeof freehandLanguage === 'function' && typeof freehandPen === 'function' \
&& typeof freehandWelcomeMotion === 'function'",
        WAIT,
    )
    .expect("the native scripts bridge");
    page.eval("freehandLanguage('zh'); true")
        .expect("translate");
    page.wait_for(
        "document.querySelector('#new span').textContent === '新建会话'",
        WAIT,
    )
    .expect("the Rust Chinese chrome");
    page.eval("freehandLanguage('en'); true")
        .expect("restore English");
    page.eval(
        "window.previewMessage = null; window.addEventListener('message', \
(event) => { if (event.data === 'preview-ran') window.previewMessage = event.origin; }); true",
    )
    .expect("the preview listener");

    // Trust is confirmed with a real pointer click; the message itself is sent with a real Enter key.
    page.enter_text("hello native", false).expect("type");
    page.key("Enter", 0).expect("send");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .choices button:first-child'))",
        WAIT,
    )
    .expect("the trust dialog");
    page.click("dialog[open] .choices button:first-child")
        .expect("trust");
    page.wait_for(
        "document.querySelectorAll('.you').length === 1 && view.state?.busy",
        WAIT,
    )
    .expect("the first turn");
    let session = page.eval("view.session").expect("the session");
    let session_text = session.as_str().expect("a session id").to_owned();

    // The queued message is taken back before the gated first reply, so the provider must never see it.
    page.enter_text("queued fixture", false)
        .expect("type queued");
    page.key("Enter", 2).expect("queue");
    let queued = r#"#outbox [data-id][data-mode="queue"] button[data-take-back]"#;
    page.wait_for(
        &format!(
            "Boolean(document.querySelector({}))",
            json_string(&json!(queued))
        ),
        WAIT,
    )
    .expect("the queued message");
    let outbox = page
        .eval("document.getElementById('outbox').textContent")
        .expect("outbox");
    assert!(
        outbox
            .as_str()
            .unwrap_or_default()
            .contains("queued fixture")
    );
    page.click(queued).expect("take back");
    page.wait_for(
        "document.getElementById('input').value === 'queued fixture'",
        WAIT,
    )
    .expect("the recalled draft");
    page.wait_for(
        &format!("!document.querySelector({})", json_string(&json!(queued))),
        WAIT,
    )
    .expect("the outbox cleared");
    release.store(true, Ordering::Relaxed);
    page.wait_for(
        "document.querySelectorAll('.you').length === 1 \
&& document.querySelectorAll('.say').length >= 1 && view.state && !view.state.busy",
        TURN,
    )
    .expect("the first reply");
    assert_eq!(
        page.eval("document.querySelector('.you .text').textContent")
            .expect("the sent text")
            .as_str(),
        Some("hello native")
    );
    assert!(
        page.eval("document.querySelector('.say').textContent")
            .expect("the reply")
            .as_str()
            .unwrap_or_default()
            .starts_with("First native reply")
    );
    assert_eq!(
        provider.request_count(),
        1,
        "the recalled message reached the provider"
    );
    let captured = serde_json::to_string(&provider.requests()).expect("captured requests");
    assert!(!captured.contains("queued fixture"));
    assert!(captured.contains("hello native"));

    // The draft crosses localStorage and the server's save endpoint: a fresh Chrome profile sees it.
    page.enter_text("draft survives reload", true)
        .expect("draft");
    assert_eq!(
        page.eval("document.getElementById('input').value")
            .expect("the draft value")
            .as_str(),
        Some("draft survives reload")
    );
    page.wait_for(
        "fetch('/api/workbench/bootstrap.js').then(r => r.text()).then(s => \
s.includes('draft survives reload'))",
        Duration::from_secs(20),
    )
    .expect("the server saved the draft");
    let mut other = Chrome::launch(&chrome).expect("a second Chrome profile");
    other
        .navigate(&format!("{}#{}", fixture.server.url, session_text))
        .expect("navigate the fresh profile");
    other
        .wait_for(
            "Boolean(window.freehandWasm && window.freehandWasm.ready && window.freehandComposer \
&& document.getElementById('app'))",
            TURN,
        )
        .expect("the fresh profile did not become ready");
    other
        .wait_for(
            "document.getElementById('input').value === 'draft survives reload'",
            Duration::from_secs(20),
        )
        .expect("the fresh profile did not load the draft");
    other
        .wait_for(
            &format!("view.session === {}", json_string(&session)),
            Duration::from_secs(20),
        )
        .expect("the fresh profile did not open the same session");

    let replaced = page
        .eval("Promise.all([openSession(view.session), openSession(view.session)])")
        .expect("overlapping opens of the same session");
    assert_eq!(replaced, json!([false, true]));
    page.eval(
        "(() => { const input = document.getElementById('input'); input.focus(); \
input.setSelectionRange(0, 0); return true; })()",
    )
    .expect("focus the restored draft at its first character");
    page.key("ArrowUp", 0).expect("recall the prior message");
    page.wait_for(
        "document.getElementById('input').value === 'hello native'",
        WAIT,
    )
    .expect("recall from the newly loaded history");
    page.key("ArrowDown", 0).expect("restore the draft");
    page.wait_for(
        "document.getElementById('input').value === 'draft survives reload'",
        WAIT,
    )
    .expect("the draft after leaving message recall");

    // A second turn draws the timeline; hovering a mark previews it, Escape closes it, and a click focuses it.
    page.enter_text("second native", true).expect("type second");
    page.key("Enter", 0).expect("send second");
    page.wait_for(
        "document.querySelectorAll('.you').length === 2 \
&& document.querySelectorAll('.say').length >= 2 && view.state && !view.state.busy",
        TURN,
    )
    .expect("the second reply");
    page.wait_for(
        "Boolean(document.querySelector('nav.timeline:not([hidden]) .timeline-mark'))",
        Duration::from_secs(20),
    )
    .expect("the timeline");
    let point = page
        .eval(
            "(() => { const r = document.querySelector('nav.timeline .timeline-mark')\
.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; })()",
        )
        .expect("the mark point");
    let x = point[0].as_f64().expect("x");
    let y = point[1].as_f64().expect("y");
    page.call(
        "Input.dispatchMouseEvent",
        json!({"type": "mouseMoved", "x": x, "y": y}),
    )
    .expect("hover");
    page.wait_for("!document.getElementById('timeline-preview').hidden", WAIT)
        .expect("the timeline preview");
    page.key("Escape", 0).expect("escape");
    page.wait_for("document.getElementById('timeline-preview').hidden", WAIT)
        .expect("the preview closed");
    page.click("nav.timeline .timeline-mark")
        .expect("select the mark");
    page.wait_for("document.activeElement.classList.contains('you')", WAIT)
        .expect("the selected turn");

    // A page command is routed by the Rust decision instead of being sent, and a composing Enter is not a send.
    page.enter_text("/h", true).expect("type the help command");
    page.wait_for(
        "Boolean(document.querySelector('#popup:not([hidden]) button[data-index] .k')) \
&& document.querySelector('#popup button[data-index] .k').textContent === '/help'",
        WAIT,
    )
    .expect("the Rust slash menu");
    let composing = page
        .eval(
            "(() => { const input = document.getElementById('input'); \
input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true, \
cancelable: true })); return input.value; })()",
        )
        .expect("a composing Enter");
    assert_eq!(composing, json!("/h"));
    page.key("Enter", 0).expect("run the command");
    page.wait_for("Boolean(document.querySelector('dialog[open]'))", WAIT)
        .expect("the help command");
    page.key("Escape", 0).expect("close help");
    page.wait_for(
        "!document.querySelector('dialog[open]') && document.getElementById('input').value === ''",
        WAIT,
    )
    .expect("the command ran and left the input empty");
    assert_eq!(provider.request_count(), 2);

    // A file mention comes from the server asynchronously; Tab accepts it into the input.
    page.enter_text("@readme", true).expect("mention a file");
    page.wait_for(
        "document.querySelector('#popup:not([hidden]) button[data-index] .k')?.textContent \
=== 'readme.md'",
        WAIT,
    )
    .expect("the file suggestion");
    page.key("Tab", 0).expect("accept the file");
    page.wait_for(
        "document.getElementById('input').value === 'readme.md '",
        WAIT,
    )
    .expect("the mentioned path");
    page.eval("setInput(''); true").expect("clear the mention");
    page.wait_for("document.getElementById('input').value === ''", WAIT)
        .expect("the cleared input");

    // Find is the Rust matcher over the page's text nodes; its label and step come from the same module.
    page.eval(
        "openFind(); document.getElementById('findtext').value = 'First native reply'; \
document.getElementById('findtext').dispatchEvent(new Event('input'))",
    )
    .expect("find the reply");
    page.wait_for(
        "document.getElementById('findcount').textContent === '1 of 1'",
        WAIT,
    )
    .expect("one find match");
    page.key("Escape", 0).expect("close find");
    page.wait_for(
        "document.getElementById('findbar').hidden && document.activeElement.id === 'input'",
        WAIT,
    )
    .expect("find closed");

    // The session menu is placed and walked by the Rust menu decisions.
    page.click("#more").expect("open menu");
    page.wait_for("Boolean(document.querySelector('.pop'))", WAIT)
        .expect("the menu");
    page.key("ArrowDown", 0).expect("move in menu");
    page.wait_for("Boolean(document.activeElement.closest('.pop'))", WAIT)
        .expect("the menu item focus");
    page.key("Escape", 0).expect("close menu");
    page.wait_for("!document.querySelector('.pop')", WAIT)
        .expect("the menu closed");

    // A backdrop press cancels a dialog through the Rust outside/drag decision.
    page.eval("window.dialogChoice = 'pending'; choose('Test dialog', 'Body', [{value: true, label: 'One'}]) \
.then((value) => { window.dialogChoice = value; }); true")
        .expect("open test dialog");
    page.wait_for("Boolean(document.querySelector('dialog[open]'))", WAIT)
        .expect("the test dialog");
    for kind in ["mousePressed", "mouseReleased"] {
        page.call(
            "Input.dispatchMouseEvent",
            json!({"type": kind, "x": 4, "y": 4, "button": "left", "clickCount": 1}),
        )
        .expect("backdrop click");
    }
    page.wait_for(
        "!document.querySelector('dialog[open]') && window.dialogChoice === null",
        WAIT,
    )
    .expect("the backdrop cancelled");
    assert_eq!(provider.request_count(), 2);
    let requests = provider.requests();
    assert!(requests[1].to_string().contains("second native"));
    assert!(!requests[1].to_string().contains("queued fixture"));

    // Each conversation keeps its own draft while the page switches between them.
    page.enter_text("draft in the first", false)
        .expect("first draft");
    page.click("#new").expect("new conversation");
    page.wait_for(
        "!view.session && document.getElementById('input').value === ''",
        WAIT,
    )
    .expect("the new conversation");
    page.enter_text("start another conversation", false)
        .expect("type separate");
    page.key("Enter", 0).expect("send separate");
    page.wait_for(
        "document.querySelector('.say')?.textContent.includes('A separate conversation') \
&& !view.state?.busy",
        TURN,
    )
    .expect("the separate conversation");
    let second = page.eval("view.session").expect("the second session");
    let second_text = second.as_str().expect("a second session id").to_owned();
    assert_ne!(second_text, session_text);
    page.enter_text("draft in the second", false)
        .expect("second draft");
    let first_row = session_row(&session_text);
    page.wait_for(
        &format!(
            "Boolean(document.querySelector({}))",
            json_string(&json!(first_row))
        ),
        WAIT,
    )
    .expect("the first session row");
    page.click(&first_row).expect("first session row");
    page.wait_for(&format!("view.session === {}", json_string(&session)), WAIT)
        .expect("the first session");
    page.wait_for(
        "document.getElementById('input').value === 'draft in the first'",
        WAIT,
    )
    .expect("the first draft");
    let second_row = session_row(&second_text);
    page.wait_for(
        &format!(
            "Boolean(document.querySelector({}))",
            json_string(&json!(second_row))
        ),
        WAIT,
    )
    .expect("the second session row exists");
    page.click(&second_row).expect("second session row");
    page.wait_for(&format!("view.session === {}", json_string(&second)), WAIT)
        .expect("the second session");
    page.wait_for(
        "document.getElementById('input').value === 'draft in the second'",
        WAIT,
    )
    .expect("the second draft");

    for (action, draft) in [
        ("back", "draft in the first"),
        ("forward", "draft in the second"),
    ] {
        page.eval(&format!("history.{action}(); true"))
            .expect("navigate through browser history");
        page.wait_for(
            &format!(
                "document.getElementById('input').value === {}",
                json_string(&json!(draft))
            ),
            WAIT,
        )
        .expect("history navigation restores the corresponding draft");
    }

    page.eval("freehandWorkbench.open('shortcuts')")
        .expect("open shortcuts");
    let files_shortcut = "[data-shortcut=files]";
    page.wait_for(
        "Boolean(document.querySelector('[data-shortcut=files]'))",
        WAIT,
    )
    .expect("the Files binding");
    page.click(files_shortcut).expect("record a shortcut");
    page.key("c", 2).expect("try the reserved copy shortcut");
    page.wait_for(
        "document.getElementById('toasts').textContent.includes('Editing and system shortcuts are reserved')",
        WAIT,
    )
    .expect("the browser refuses the reserved shortcut");
    page.click(files_shortcut).expect("record a new shortcut");
    page.key("6", 1).expect("bind Alt+6");
    page.wait_for(
        "document.querySelector('[data-shortcut=files]')?.dataset.combo === 'Alt+6'",
        WAIT,
    )
    .expect("the Files binding has changed");
    page.key("Escape", 0).expect("close Settings");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("global shortcuts are active again");
    page.key("6", 1).expect("use Alt+6");
    page.wait_for(
        "Boolean(document.querySelector('.file-tree .file-row'))",
        WAIT,
    )
    .expect("the new shortcut opens Files");
    page.click("#drawer-close").expect("close Files");
    page.wait_for("!document.getElementById('side').inert", WAIT)
        .expect("the responsive sidebar is interactive again");

    // Model labels, sources and favorite grouping come from the Rust row model.
    page.eval(
        "view.modelsContext = modelsContext(); view.models = ['acme-dev-anthropic-claude-opus-5-5', \
'gpt-5.1-codex']; view.modelsError = null; view.modelsLoading = Promise.resolve(); \
keep('freehand.favoriteModels', ['gpt-5.1-codex']); pickModelAndEffort(); true",
    )
    .expect("open the model picker");
    page.wait_for(
        "document.querySelectorAll('.model-list button').length === 2",
        WAIT,
    )
    .expect("the model rows");
    let rows = page
        .eval(
            "[...document.querySelectorAll('.model-list button')].map((button) => ({ \
title: button.title, label: button.querySelector('.name')?.textContent, \
source: button.querySelector('.source')?.textContent, star: Boolean(button.querySelector('.star.on')) }))",
        )
        .expect("the model rows' labels");
    assert_eq!(rows[0]["title"], json!("gpt-5.1-codex"));
    assert_eq!(rows[0]["label"], json!("GPT-5.1 Codex"));
    assert_eq!(
        rows[1]["title"],
        json!("acme-dev-anthropic-claude-opus-5-5")
    );
    assert_eq!(rows[1]["label"], json!("Claude Opus 5.5"));
    assert_eq!(rows[1]["source"], json!("acme"));
    assert_eq!(rows[0]["star"], json!(true));
    page.eval("closeMenus(); view.modelsLoading = null; true")
        .expect("close the model picker");

    // Folding a project hides its rows in Rust and opening it brings them back.
    page.eval("document.querySelector('#projects .proj-head').click(); true")
        .expect("fold the project");
    page.wait_for(
        "!document.querySelector('#projects .proj').classList.contains('open')",
        WAIT,
    )
    .expect("the folded project");
    page.eval("document.querySelector('#projects .proj-head').click(); true")
        .expect("open the project");
    page.wait_for(
        "document.querySelector('#projects .proj').classList.contains('open')",
        WAIT,
    )
    .expect("the open project");

    // The Rust focus policy moves through the rows and stops at the ends.
    page.wait_for(
        "document.querySelectorAll('#sessions .row').length >= 2",
        WAIT,
    )
    .expect("both session rows");
    page.eval("document.querySelector('#sessions .row').focus(); true")
        .expect("focus the first row");
    page.key("ArrowDown", 0).expect("move down");
    page.wait_for(
        "document.activeElement === document.querySelectorAll('#sessions .row')[1]",
        WAIT,
    )
    .expect("the next row focus");

    // The read-only preview renders markdown, and an HTML document gets a sandboxed cross-origin frame.
    page.eval("previewFile(view.session, 'readme.md')")
        .expect("preview readme");
    page.wait_for(
        "document.querySelector('.preview-markdown h1')?.textContent === 'Preview fixture'",
        Duration::from_secs(20),
    )
    .expect("the markdown preview");
    page.eval("previewFile(view.session, 'danger.html')")
        .expect("preview html");
    page.wait_for(
        "Boolean(document.querySelector('.file-preview:not([hidden]) .preview-html'))",
        Duration::from_secs(20),
    )
    .expect("the HTML preview");
    page.wait_for("window.previewMessage !== null", WAIT)
        .expect("the isolated document did not run");
    let isolation = page
        .eval(
            "(() => { const frame = document.querySelector('.preview-html'); \
const url = new URL(frame.src); return {sandbox: frame.sandbox.value, \
crossOrigin: url.hostname !== location.hostname || url.port !== location.port, \
parentAccess: Boolean(frame.contentDocument), pwned: Boolean(window.pwned), \
origin: window.previewMessage}; })()",
        )
        .expect("the preview isolation");
    assert_eq!(isolation["sandbox"], json!("allow-scripts"));
    assert_eq!(isolation["crossOrigin"], json!(true));
    assert_eq!(isolation["parentAccess"], json!(false));
    assert_eq!(isolation["pwned"], json!(false));
    assert_eq!(
        isolation["origin"],
        json!("null"),
        "a sandboxed opaque origin"
    );

    // Hold the first PTY write until a second chunk and Enter have been typed.
    page.eval("freehandWorkbench.open('terminal')")
        .expect("open terminal");
    page.wait_for(
        "Boolean(document.querySelector('.term-tab')) && !document.querySelector('.termdock').hidden",
        Duration::from_secs(20),
    )
    .expect("the terminal");
    page.eval("document.querySelector('.term-input').focus()")
        .expect("focus terminal");
    let turns = provider.request_count();
    page.eval(
        "(() => { const send = window.fetch; window.secondTerminalWrite = new Promise((done) => {
           window.fetch = (url, opts) => {
             const text = url === '/api/workbench/terminal' && JSON.parse(opts?.body || '{}').text;
             if (text?.startsWith?.('printf')) {
               return new Promise(resolve => { window.releaseTerminalWrite = () => resolve(send(url, opts)); });
             }
             const response = send(url, opts);
             if (text === 'browser-ok') response.then(done);
             return response;
           };
         }); window.restoreTerminalFetch = () => { window.fetch = send; }; return true; })()",
    )
    .expect("gate the first write");
    page.insert_text("printf 'pty-%s\\n' ")
        .expect("first terminal chunk");
    page.wait_for("Boolean(window.releaseTerminalWrite)", WAIT)
        .expect("the first terminal write is held");
    page.insert_text("browser-ok")
        .expect("second terminal chunk");
    page.key("Enter", 0).expect("terminal enter");
    page.eval(
        "Promise.race([secondTerminalWrite, new Promise(done => setTimeout(done, 200))])\
         .then(() => { releaseTerminalWrite(); restoreTerminalFetch(); return true; })",
    )
    .expect("release the terminal write");
    page.wait_for(
        "document.querySelector('.terminal-screen').textContent.includes('pty-browser-ok')",
        Duration::from_secs(20),
    )
    .expect("the PTY output");
    assert_eq!(provider.request_count(), turns);

    assert!(
        page.exceptions.is_empty(),
        "JS exceptions: {:?}",
        page.exceptions
    );
    assert!(
        page.console_errors.is_empty(),
        "Console errors: {:?}",
        page.console_errors
    );
    assert!(
        other.exceptions.is_empty(),
        "JS exceptions in the fresh profile: {:?}",
        other.exceptions
    );
    assert!(
        other.console_errors.is_empty(),
        "Console errors in the fresh profile: {:?}",
        other.console_errors
    );
}

/// The page's persistence seam is Rust/Wasm: `Storage.prototype` keeps the browser's receiver and
/// argument rules, the model's debounce and save fetch reach the server, a failed save recovers on
/// `online`, desktop backup/ack are confirmed, and a fresh profile bootstraps saved state in order.
#[test]
fn real_chrome_saved_state_storage_seam() {
    let Some(chrome) = chrome::chrome_or_skip("saved-state browser acceptance") else {
        return;
    };
    let provider = Provider::start(vec![]);
    let fixture = Fixture::start(&provider);
    let mut page = Chrome::launch(&chrome).expect("launch Chrome");
    page.navigate(&fixture.server.url).expect("navigate");
    page.wait_for(
        "typeof view !== 'undefined' && Boolean(view.overview) \
&& Boolean(window.freehandWasm?.ready && document.getElementById('app'))",
        TURN,
    )
    .expect("the native page did not become ready");

    assert_eq!(
        page.eval("typeof window.freehandStorage.flush")
            .expect("flush surface"),
        json!("function")
    );
    assert_eq!(
        page.eval("typeof window.freehandStorage.error")
            .expect("error surface"),
        json!("string")
    );

    page.eval(
        "(() => { window.storagePosts = []; const native = window.fetch; \
window.fetch = (input, init) => { \
const url = String(typeof input === 'string' ? input : input?.url); \
if (url === '/api/workbench/state') window.storagePosts.push({ body: init?.body ?? null, \
keepalive: Boolean(init?.keepalive) }); \
return native(input, init); }; return true; })()",
    )
    .expect("instrument the save fetch");

    // The patched prototype keeps native receiver, stringification and exception rules.
    let semantics = page
        .eval(
            "(() => { const out = {}; \
try { Storage.prototype.getItem.call({}, 'folded'); out.receiver = 'no throw'; } \
catch (error) { out.receiver = error.constructor.name; } \
try { Storage.prototype.removeItem.call({}, 'folded'); out.remove = 'no throw'; } \
catch (error) { out.remove = error.constructor.name; } \
localStorage.setItem({ toString: () => 'coerced-key' }, { toString: () => 'coerced-value' }); \
out.coerced = localStorage.getItem('coerced-key'); \
try { localStorage.getItem({ toString: () => { throw new Error('coercion'); } }); \
out.coercion = 'no throw'; } catch (error) { out.coercion = error.message; } \
sessionStorage.setItem('coerced-key', 'session-only'); \
out.session = Storage.prototype.getItem.call(sessionStorage, 'coerced-key'); \
const rawKey = String.fromCharCode(0xd800), rawValue = String.fromCharCode(0xdfff); \
out.rawUnits = [localStorage, sessionStorage].every((storage) => { \
  storage.setItem(rawKey, rawValue); const stored = storage.getItem(rawKey); \
  storage.removeItem(rawKey); return stored === rawValue && storage.getItem(rawKey) === null; }); \
out.local = localStorage.getItem('coerced-key'); return out; })()",
        )
        .expect("the storage semantics");
    assert_eq!(semantics["receiver"], json!("TypeError"));
    assert_eq!(semantics["remove"], json!("TypeError"));
    assert_eq!(semantics["coerced"], json!("coerced-value"));
    assert_eq!(semantics["coercion"], json!("coercion"));
    assert_eq!(semantics["session"], json!("session-only"));
    assert_eq!(semantics["rawUnits"], true);
    assert_eq!(semantics["local"], json!("coerced-value"));
    page.eval("window.freehandStorage.flush()")
        .expect("settle startup saves");
    page.eval("window.storagePosts.length = 0; true")
        .expect("clear startup saves");
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        !page
            .eval("window.storagePosts.some((post) => String(post.body).includes('coerced-key'))")
            .expect("isolation")
            .as_bool()
            .unwrap_or(true),
        "sessionStorage must never reach the save endpoint"
    );

    // A change waits for the debounce and then reaches the server through the save endpoint.
    page.eval("window.storagePosts.length = 0; true")
        .expect("clear the isolation posts");
    page.eval("localStorage.setItem('folded', JSON.stringify([view.cwd])); true")
        .expect("a mirrored change");
    assert_eq!(
        page.eval("window.storagePosts.length").expect("debounce"),
        json!(0),
        "the save must wait for the debounce"
    );
    page.wait_for("window.storagePosts.length === 1", WAIT)
        .expect("the debounced save");
    let first = page
        .eval("window.storagePosts[0]")
        .expect("the debounced request");
    assert_eq!(first["keepalive"], json!(false));
    assert!(
        first["body"]
            .as_str()
            .unwrap_or_default()
            .contains("folded")
    );
    page.wait_for(
        "fetch('/api/workbench/bootstrap.js').then(r => r.text()).then(s => s.includes(view.cwd))",
        Duration::from_secs(20),
    )
    .expect("the server saved the change");
    assert_eq!(
        page.eval("window.freehandStorage.flush()")
            .expect("an idle flush"),
        json!(true)
    );

    // The desktop backup receives each change and the acknowledgement its saved payload.
    page.eval(
        "window.desktopSaved = []; window.desktopAcked = []; window.freehandDesktop = { \
saveUIState: (value) => { window.desktopSaved.push(value); return 0; }, \
ackUIState: (value) => { window.desktopAcked.push(value); return Promise.resolve(); } }; \
localStorage.setItem('freehand.desktop', 'exported'); true",
    )
    .expect("desktop hooks");
    assert_eq!(
        page.eval("window.freehandStorage.flush()")
            .expect("ack flush"),
        json!(true)
    );
    assert!(
        page.eval("JSON.stringify(window.desktopSaved).includes('\\\"freehand.desktop\\\":\\\"exported\\\"')")
            .expect("the backup")
            .as_bool()
            .unwrap_or(false)
    );
    assert!(
        page.eval("JSON.stringify(window.desktopAcked).includes('\\\"freehand.desktop\\\":\\\"exported\\\"')")
            .expect("the ack")
            .as_bool()
            .unwrap_or(false)
    );
    page.eval("window.freehandDesktop = null; true")
        .expect("drop the desktop hooks");

    // A failed save keeps the warning and requeues until `online` starts a successful retry.
    page.eval(
        "(() => { window.failNextSave = true; const native = window.fetch; \
window.fetch = (input, init) => { const url = String(typeof input === 'string' ? input : input?.url); \
if (url === '/api/workbench/state' && window.failNextSave) { window.failNextSave = false; \
return Promise.reject(new TypeError('Failed to fetch')); } return native(input, init); }; \
localStorage.setItem('freehand.retry', 'recovered'); return true; })()",
    )
    .expect("fail the next save");
    page.wait_for("window.freehandStorage.error !== ''", WAIT)
        .expect("the failed save warning");
    page.eval("dispatchEvent(new Event('online')); true")
        .expect("recover online");
    page.wait_for(
        "window.freehandStorage.error === '' && window.storagePosts.some((post) => \
String(post.body).includes('freehand.retry'))",
        WAIT,
    )
    .expect("the online retry");
    page.wait_for(
        "fetch('/api/workbench/bootstrap.js').then(r => r.text()).then(s => s.includes('recovered'))",
        Duration::from_secs(20),
    )
    .expect("the recovered value reached the server");

    // A save that is still in flight makes the next flush wait, then send the newer value.
    page.eval(
        "(() => { window.heldStorage = false; const native = window.fetch; \
window.fetch = (input, init) => { const url = String(typeof input === 'string' ? input : input?.url); \
if (url === '/api/workbench/state' && !window.heldStorage) { window.heldStorage = true; \
return new Promise((resolve) => { window.releaseHeldStorage = () => resolve(native(input, init)); }); } \
return native(input, init); }; \
localStorage.setItem('freehand.inflight', 'first'); \
window.firstFlush = window.freehandStorage.flush(); return true; })()",
    )
    .expect("hold the first save");
    page.wait_for("typeof window.releaseHeldStorage === 'function'", WAIT)
        .expect("the first save is in flight");
    page.eval(
        "localStorage.setItem('freehand.inflight', 'latest'); \
window.secondFlush = window.freehandStorage.flush(); true",
    )
    .expect("queue the newer value");
    assert_eq!(
        page.eval(
            "window.releaseHeldStorage(); Promise.all([window.firstFlush, window.secondFlush])"
        )
        .expect("the in-flight saves"),
        json!([true, true])
    );
    page.wait_for(
        "fetch('/api/workbench/bootstrap.js').then(r => r.text()).then(s => s.includes('latest'))",
        Duration::from_secs(20),
    )
    .expect("the newer value reached the server");

    // `pagehide` saves drafts first, and only a body under the keepalive byte quota uses keepalive.
    page.eval(
        "window.pagehideSaves = 0; window.saveDrafts = () => { window.pagehideSaves += 1; }; \
window.storagePosts.length = 0; localStorage.setItem('freehand.leaving', 'small'); \
dispatchEvent(new PageTransitionEvent('pagehide')); true",
    )
    .expect("pagehide");
    page.wait_for(
        "window.pagehideSaves === 1 && window.storagePosts.length > 0",
        WAIT,
    )
    .expect("the pagehide save");
    let leaving = page
        .eval("window.storagePosts.find((post) => String(post.body).includes('freehand.leaving'))")
        .expect("the pagehide request");
    assert_eq!(leaving["keepalive"], json!(true));
    assert_eq!(
        page.eval("window.freehandStorage.flush()")
            .expect("settle the small save"),
        json!(true)
    );
    page.eval(
        "window.storagePosts.length = 0; \
localStorage.setItem('freehand.drafts', JSON.stringify({ big: 'x'.repeat(60000) })); \
dispatchEvent(new PageTransitionEvent('pagehide')); true",
    )
    .expect("the large pagehide save");
    page.wait_for("window.storagePosts.length > 0", WAIT)
        .expect("the large save");
    let large = page
        .eval("window.storagePosts[0]")
        .expect("the large request");
    assert!(
        large["body"].as_str().map(str::len).unwrap_or(0) > 50_000,
        "the test body must exceed the keepalive quota"
    );
    assert_eq!(large["keepalive"], json!(false));

    // A fresh profile sees the server's saved values already in localStorage before its page reads
    // them: the folded project was saved above, and the Rust sidebar reads it during startup.
    let mut other = Chrome::launch(&chrome).expect("a second Chrome profile");
    other
        .navigate(&fixture.server.url)
        .expect("navigate the fresh profile");
    other
        .wait_for(
            "typeof view !== 'undefined' && Boolean(view.overview) \
&& [...document.querySelectorAll('#projects .proj')].some((section) => \
section.querySelector('[data-menu]')?.getAttribute('data-menu') === 'project:' + view.cwd \
&& !section.classList.contains('open')) \
&& localStorage.getItem('folded') === JSON.stringify([view.cwd])",
            TURN,
        )
        .expect("the saved state must be in localStorage before app.js reads it");

    assert!(
        page.exceptions.is_empty(),
        "JS exceptions: {:?}",
        page.exceptions
    );
    assert!(
        page.console_errors.is_empty(),
        "Console errors: {:?}",
        page.console_errors
    );
    assert!(
        other.exceptions.is_empty(),
        "JS exceptions in the fresh profile: {:?}",
        other.exceptions
    );
    assert!(
        other.console_errors.is_empty(),
        "Console errors in the fresh profile: {:?}",
        other.console_errors
    );
}

#[test]
fn real_chrome_suggestions_race_and_draft_restoration() {
    let Some(chrome) = chrome::chrome_or_skip("suggestion browser acceptance") else {
        return;
    };
    let release = Arc::new(AtomicBool::new(false));
    let provider = Provider::start(vec![
        Reply::Gate {
            release: Arc::clone(&release),
            response: response(vec![message("First suggestion turn.")]),
        },
        Reply::Response(response(vec![message("Next step?")])),
        Reply::Response(response(vec![message("Second suggestion turn.")])),
        Reply::Response(response(vec![message("A stale idea?")])),
    ]);
    let fixture = Fixture::start(&provider);
    let mut page = Chrome::launch(&chrome).expect("launch Chrome");
    page.navigate(&fixture.server.url).expect("navigate");
    page.wait_for(
        "Boolean(window.freehandWasm && window.freehandWasm.ready && window.freehandComposer \
&& document.getElementById('app'))",
        TURN,
    )
    .expect("the native page did not become ready");
    page.wait_for("Boolean(view.overview)", WAIT)
        .expect("the workspace overview did not load");

    page.enter_text("start suggestions", false)
        .expect("type the first message");
    page.key("Enter", 0).expect("send");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .choices button:first-child'))",
        WAIT,
    )
    .expect("the trust dialog");
    page.click("dialog[open] .choices button:first-child")
        .expect("trust");
    page.wait_for(
        "document.querySelectorAll('.you').length === 1 && view.state?.busy",
        WAIT,
    )
    .expect("the first turn");
    let session = page.eval("view.session").expect("the session");
    let session_text = session.as_str().expect("a session id").to_owned();

    // The opt-in setting lands while the gated turn runs, so the idle state already carries it.
    page.eval(&format!(
        "api('/api/sessions/{session_text}/config', {{key: 'next_question', value: true}}).then(() => true)"
    ))
    .expect("enable suggestions");
    release.store(true, Ordering::Relaxed);
    page.wait_for(
        "view.state && !view.state.busy && view.state.next_question === true \
&& Boolean(view.state.suggestion_turn)",
        TURN,
    )
    .expect("the opted-in idle state");
    page.wait_for(
        "!document.getElementById('next-question').hidden \
&& document.getElementById('next-question-text').textContent === 'Next step?'",
        TURN,
    )
    .expect("the suggestion hint");
    let deadline = Instant::now() + TURN;
    while provider.request_count() < 2 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(provider.request_count(), 2, "one prediction per turn");

    // A real Tab accepts it into the draft: no new message and no model request.
    page.key("Tab", 0).expect("accept the suggestion");
    page.wait_for(
        "document.getElementById('input').value === 'Next step?' \
&& document.getElementById('next-question').hidden",
        WAIT,
    )
    .expect("the accepted draft");
    assert_eq!(
        page.eval("document.querySelectorAll('.you').length")
            .expect("the sent messages"),
        json!(1),
        "acceptance sent a message"
    );
    assert_eq!(provider.request_count(), 2, "acceptance asked the model");

    // Clearing the draft restores the already-paid result. keepDraft is the page's own draft hook.
    page.eval(
        "document.getElementById('input').value = ''; \
document.getElementById('input').dispatchEvent(new Event('input')); keepDraft(); true",
    )
    .expect("clear the draft");
    page.wait_for(
        "!document.getElementById('next-question').hidden \
&& document.getElementById('next-question-text').textContent === 'Next step?'",
        WAIT,
    )
    .expect("the restored suggestion");
    assert_eq!(
        provider.request_count(),
        2,
        "the restored draft asked the model again"
    );

    // Navigation is not dismissal: the server's cache answers the return visit without the provider.
    page.click("#new").expect("leave for a new conversation");
    page.wait_for(
        "!view.session && document.getElementById('next-question').hidden",
        WAIT,
    )
    .expect("the new conversation");
    let row = session_row(&session_text);
    page.wait_for(
        &format!(
            "Boolean(document.querySelector({}))",
            json_string(&json!(row))
        ),
        WAIT,
    )
    .expect("the session row");
    page.click(&row).expect("return to the session");
    page.wait_for(
        &format!("view.session === {}", json_string(&json!(session_text))),
        WAIT,
    )
    .expect("the returned session");
    page.wait_for(
        "!document.getElementById('next-question').hidden \
&& document.getElementById('next-question-text').textContent === 'Next step?'",
        TURN,
    )
    .expect("the cached suggestion on return");
    assert_eq!(
        provider.request_count(),
        2,
        "the return visit asked the provider instead of the cache"
    );

    page.enter_text("second suggestion turn", false)
        .expect("type the second message");
    page.key("Enter", 0).expect("send the second message");
    page.wait_for("view.state?.busy", WAIT)
        .expect("the second turn started");

    // Hold the turn's own suggestion request after the busy state, so typing's cancel already went out,
    // and leave while it waits so only stale delivery could show it.
    page.eval(
        "(() => { window.__send = window.fetch.bind(window); window.__holdSuggestion = true; \
window.__heldSuggestion = false; window.__suggestionSettled = false; window.__releaseSuggestion = null; \
window.fetch = (url, opts) => { \
  const href = typeof url === 'string' ? url : url.url; \
  if (window.__holdSuggestion && href.includes('/suggestion')) { \
    const body = typeof url === 'string' ? Promise.resolve(opts && opts.body ? opts.body : '{}') \
      : url.clone().text(); \
    return body.then((text) => { \
      let cancel = false; \
      try { cancel = Boolean(JSON.parse(text || '{}').cancel); } catch (error) {} \
      if (cancel) return window.__send(url, opts); \
      window.__holdSuggestion = false; window.__heldSuggestion = true; \
      return new Promise((resolve) => { \
        window.__releaseSuggestion = () => { \
          window.__releaseSuggestion = null; \
          resolve(window.__send(url, opts).finally(() => { window.__suggestionSettled = true; })); \
        }; \
      }); \
    }); \
  } \
  return window.__send(url, opts); \
}; return true; })()",
    )
    .expect("gate the suggestion request");
    page.wait_for(
        "view.state && !view.state.busy && document.getElementById('next-question').hidden",
        TURN,
    )
    .expect("the second turn finished");
    page.wait_for(
        "window.__heldSuggestion === true && Boolean(window.__releaseSuggestion)",
        TURN,
    )
    .expect("the held suggestion request");
    page.click("#new").expect("leave while the request is held");
    page.wait_for("!view.session", WAIT)
        .expect("the second new conversation");
    page.eval("window.__releaseSuggestion(); true")
        .expect("release the late suggestion");
    page.wait_for(
        "window.__suggestionSettled === true && document.getElementById('next-question').hidden",
        WAIT,
    )
    .expect("the late answer settled");
    thread::sleep(Duration::from_millis(200));
    assert!(
        page.eval("document.getElementById('next-question').hidden")
            .expect("the hint after the race")
            .as_bool()
            .unwrap_or(false),
        "a suggestion for the left session appeared"
    );
    assert_ne!(
        page.eval("document.getElementById('next-question-text').textContent")
            .expect("the late words")
            .as_str(),
        Some("A stale idea?")
    );

    assert!(
        page.exceptions.is_empty(),
        "JS exceptions: {:?}",
        page.exceptions
    );
    assert!(
        page.console_errors.is_empty(),
        "Console errors: {:?}",
        page.console_errors
    );
}

#[test]
fn real_chrome_model_and_effort_controls() {
    let Some(chrome) = chrome::chrome_or_skip("model and effort controls") else {
        return;
    };
    let provider = Provider::start(Vec::new());
    let fixture = Fixture::start(&provider);
    let mut page = Chrome::launch(&chrome).expect("launch Chrome");
    page.navigate(&fixture.server.url).expect("navigate");
    page.wait_for(
        "Boolean(window.freehandWasm && window.freehandWasm.ready && window.freehandComposer \
&& document.getElementById('app'))",
        TURN,
    )
    .expect("the native page did not become ready");
    page.wait_for("Boolean(view.overview)", WAIT)
        .expect("the workspace overview did not load");
    page.wait_for(
        "!document.getElementById('model').hidden \
&& document.querySelector('#model .name')?.textContent === 'Fixture Model'",
        WAIT,
    )
    .expect("the chip's Rust label");
    assert_eq!(
        page.eval("document.getElementById('model').title")
            .expect("the chip tooltip")
            .as_str(),
        Some("fixture-model\nModel and reasoning effort")
    );

    page.wait_for("!view.modelsLoading", WAIT)
        .expect("the startup discovery settled before installing the test list");

    // The list comes from the Rust row model; a resolved loading promise keeps discovery off the fixture.
    page.eval(
        "view.models = ['acme-dev-anthropic-claude-opus-5-5', 'gpt-5.1-codex']; \
view.modelsContext = modelsContext(); view.modelsError = null; \
view.modelsLoading = Promise.resolve(); \
keep('freehand.favoriteModels', []); keep('freehand.recentModels', []); true",
    )
    .expect("the offline model list");
    page.eval(
        "window.pickerTrace = []; for (const kind of ['pointerdown', 'pointerup', 'click', 'focusin', 'resize']) {\
  window.addEventListener(kind, e => { const t = e.target; \
    if (window.pickerTrace.length < 50) window.pickerTrace.push([kind, t?.closest?.('#model')?.id, \
      t?.tagName, t?.className?.baseVal ?? t?.className, document.activeElement?.id, \
      Boolean(document.querySelector('.pop.models'))]); }, true); } true",
    )
    .expect("trace actual browser input");
    page.click("#model").expect("open the model picker");
    page.wait_for("Boolean(document.querySelector('.pop.models'))", WAIT)
        .unwrap_or_else(|error| {
            panic!(
                "the model picker: {error}; events: {:?}",
                page.eval("window.pickerTrace")
            )
        });
    let shape = page
        .eval(
            "({ role: document.querySelector('.pop.models').getAttribute('role'), \
label: document.querySelector('.pop.models').getAttribute('aria-label'), \
search: document.querySelector('.pop.models input').getAttribute('aria-label'), \
list: document.querySelector('.model-list').getAttribute('role'), \
focused: document.activeElement === document.querySelector('.pop.models input'), \
efforts: [...document.querySelectorAll('.pop.models .seg [role=button], .pop.models .seg button')] \
.map((button) => ({ text: button.textContent, pressed: button.getAttribute('aria-pressed') })) })",
        )
        .expect("the picker's accessibility");
    assert_eq!(shape["role"], json!("dialog"));
    assert_eq!(shape["label"], json!("Model and reasoning effort"));
    assert_eq!(shape["search"], json!("Search models"));
    assert_eq!(shape["list"], json!("listbox"));
    assert_eq!(shape["focused"], json!(true));
    let default_effort = page
        .eval("view.overview.reasoning_effort")
        .expect("the connection's effort");
    assert_eq!(shape["efforts"][2]["text"], json!("High"));
    assert_eq!(
        shape["efforts"][2]["pressed"],
        json!(if default_effort == json!("high") {
            "true"
        } else {
            "false"
        })
    );

    page.click(".pop.models input").expect("focus the search");
    page.insert_text("opus")
        .expect("search by the visible label");
    page.wait_for(
        "document.querySelectorAll('.model-list button').length === 1 \
&& document.querySelector('.model-list button .name').textContent === 'Claude Opus 5.5'",
        WAIT,
    )
    .expect("the searched row");
    page.eval(
        "document.querySelector('.pop.models input').value = ''; \
document.querySelector('.pop.models input').dispatchEvent(new Event('input')); true",
    )
    .expect("clear the search");
    page.wait_for(
        "document.querySelectorAll('.model-list button').length === 2",
        WAIT,
    )
    .expect("the full list again");

    // Mod-D stars the highlighted row without choosing it; the star click does the same.
    page.key("d", 2).expect("favorite from the keyboard");
    page.wait_for(
        "document.querySelector('.model-list button[title=\"acme-dev-anthropic-claude-opus-5-5\"] .star') \
?.classList.contains('on') && JSON.parse(localStorage.getItem('freehand.favoriteModels')) \
.includes('acme-dev-anthropic-claude-opus-5-5')",
        WAIT,
    )
    .expect("the keyboard favorite");
    // The star of a row that is not highlighted is hidden: a real pointer move highlights it first.
    let row = page
        .eval(
            "(() => { const row = document.querySelector('.model-list button[title=\"gpt-5.1-codex\"]'); \
const box = row.getBoundingClientRect(); return [box.x + box.width / 2, box.y + box.height / 2]; })()",
        )
        .expect("the row's point");
    page.call(
        "Input.dispatchMouseEvent",
        json!({"type": "mouseMoved", "x": row[0], "y": row[1]}),
    )
    .expect("hover the row");
    page.wait_for(
        "document.querySelector('.model-list button[title=\"gpt-5.1-codex\"]').classList.contains('on')",
        WAIT,
    )
    .expect("the hovered row");
    page.click(".model-list button[title=\"gpt-5.1-codex\"] .star")
        .expect("favorite by pointer");
    page.wait_for(
        "document.querySelector('.model-list button[title=\"gpt-5.1-codex\"] .star') \
?.classList.contains('on') && Boolean(document.querySelector('.pop.models'))",
        WAIT,
    )
    .expect("the pointer favorite keeps the picker open");
    let headings = page
        .eval("[...document.querySelectorAll('.model-heading')].map((heading) => heading.textContent)")
        .expect("the favorite groups");
    assert_eq!(headings, json!(["Favorites"]));

    // Before a session, a model is a draft: no config request, a scoped next value and a redrawn chip.
    page.click(".model-list button[title=\"gpt-5.1-codex\"] .name")
        .expect("pick a draft model");
    page.wait_for(
        "view.session === null && view.next?.model === 'gpt-5.1-codex' \
&& view.next?.models_scope === view.overview.models_scope \
&& document.querySelector('#model .name')?.textContent === 'GPT-5.1 Codex'",
        WAIT,
    )
    .expect("the scoped draft model");
    assert!(
        page.eval("document.getElementById('toasts').textContent")
            .expect("the draft toast")
            .as_str()
            .unwrap_or_default()
            .contains("Model: gpt-5.1-codex, for this new session")
    );
    assert_eq!(
        page.eval("JSON.parse(localStorage.getItem('freehand.recentModels'))[0]",)
            .expect("the recent pick"),
        json!("gpt-5.1-codex")
    );

    page.click("#model").expect("reopen the picker");
    page.wait_for("Boolean(document.querySelector('.pop.models'))", WAIT)
        .expect("the picker again");
    page.click(".pop.models .seg button:nth-child(3)")
        .expect("pick a draft effort");
    page.wait_for(
        "view.next?.reasoning_effort === 'high' \
&& document.querySelector('#model .effort')?.textContent === 'High' \
&& !document.querySelector('.pop.models')",
        WAIT,
    )
    .expect("the draft effort");
    assert_eq!(
        page.eval("JSON.parse(localStorage.getItem('next')).reasoning_effort")
            .expect("the saved draft"),
        json!("high")
    );

    page.click("#model").expect("open for the keyboard");
    page.wait_for(
        "Boolean(document.querySelector('.pop.models')) \
&& document.activeElement === document.querySelector('.pop.models input') \
&& document.querySelector('.model-list button.on')?.title === 'gpt-5.1-codex'",
        WAIT,
    )
    .expect("the focused search");
    page.key("ArrowDown", 0).expect("move by one row");
    page.wait_for(
        "document.querySelector('.model-list button.on')?.title === 'acme-dev-anthropic-claude-opus-5-5'",
        WAIT,
    )
    .expect("the arrow's row");
    page.key("Escape", 0).expect("close the picker");
    page.wait_for("!document.querySelector('.pop.models')", WAIT)
        .expect("the closed picker");

    page.eval(
        "view.modelsLoading = new Promise((resolve) => { window.finishModels = resolve; }); true",
    )
    .expect("hold model discovery");
    page.click("#model")
        .expect("open while discovery is pending");
    page.wait_for("Boolean(document.querySelector('.pop.models'))", WAIT)
        .expect("the first pending picker");
    page.key("Escape", 0).expect("close the first picker");
    page.wait_for("!document.querySelector('.pop.models')", WAIT)
        .expect("the closed pending picker");
    page.click("#model")
        .expect("reopen during the same discovery");
    page.wait_for("Boolean(document.querySelector('.pop.models'))", WAIT)
        .expect("the replacement picker");
    page.eval(
        "window.finishModels(); new Promise(resolve => requestAnimationFrame(() => resolve(true)))",
    )
    .expect("the shared discovery settles with the replacement open");
    assert_eq!(
        page.eval("Boolean(document.querySelector('.pop.models'))")
            .expect("the replacement after discovery"),
        json!(true)
    );
    assert!(
        page.exceptions.is_empty(),
        "JS exceptions: {:?}",
        page.exceptions
    );
    assert!(
        page.console_errors.is_empty(),
        "Console errors: {:?}",
        page.console_errors
    );
}

/// The quick switcher, its stale-search and hold-click rules, find inside folded work, and the keys that
/// route through the same Rust adapter. No model request is made: the palette and find are page work.
#[test]
fn real_chrome_navigation_widgets() {
    let Some(chrome) = chrome::chrome_or_skip("navigation widgets") else {
        return;
    };
    let provider = Provider::start(vec![]);
    let fixture = Fixture::start(&provider);
    let mut page = Chrome::launch(&chrome).expect("launch Chrome");
    page.navigate(&fixture.server.url).expect("navigate");
    page.wait_for(
        "Boolean(window.freehandWasm && window.freehandWasm.ready && window.freehandCommands \
&& document.getElementById('app'))",
        TURN,
    )
    .expect("the page did not become ready");
    page.wait_for(
        "Boolean(view.overview && view.overview.projects?.length)",
        WAIT,
    )
    .expect("the overview with the fixture project");

    // The sidebar's search button and Ctrl+K both open the Rust palette, which focuses its search field.
    page.click("#quick").expect("open the quick switcher");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open].palette')) \
&& document.querySelector('.palette').getAttribute('aria-label') === 'Quick switcher'",
        WAIT,
    )
    .expect("the quick switcher dialog");
    page.wait_for(
        "document.activeElement.classList.contains('palette-search') \
&& document.querySelector('.palette-search').getAttribute('aria-controls') === 'palette-results'",
        WAIT,
    )
    .expect("the palette search focused");
    page.key("Escape", 0).expect("close the palette");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("the palette closed");
    page.key("k", 2).expect("Ctrl+K");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open].palette'))",
        WAIT,
    )
    .expect("Ctrl+K opens the palette");

    // A stale search response must not replace the rows of a newer query.
    page.eval(
        "(() => { window.__searchHolds = {}; const native = window.fetch; \
window.__restoreSearchFetch = () => { window.fetch = native; }; \
window.fetch = (input, init) => { \
  const url = String(typeof input === 'string' ? input : input?.url); \
  if (!url.includes('/api/search')) return native(input, init); \
  const q = new URL(url, location.href).searchParams.get('q'); \
  return new Promise((resolve) => { window.__searchHolds[q] = () => resolve(new Response(JSON.stringify({ \
    hits: [{id: 'hit-' + q, title: q + ' hit', project: 'Fixture', updated: 1}], projects: []}), \
    {status: 200, headers: {'Content-Type': 'application/json'}})); }); \
}; return true; })()",
    )
    .expect("hold search responses");
    page.wait_for(
        "document.activeElement === document.querySelector('.palette-search')",
        WAIT,
    )
    .expect("the palette search is focused");
    page.insert_text("alpha").expect("type alpha");
    page.wait_for("Boolean(window.__searchHolds.alpha)", WAIT)
        .expect("the first search");
    page.eval(
        "(() => { const search = document.querySelector('.palette-search'); search.value = 'beta'; \
search.dispatchEvent(new Event('input', {bubbles: true})); return true; })()",
    )
    .expect("type beta");
    page.wait_for("Boolean(window.__searchHolds.beta)", WAIT)
        .expect("the second search");
    page.eval("window.__searchHolds.beta(); true")
        .expect("answer beta");
    page.wait_for(
        "document.querySelector('.palette-option .name')?.textContent === 'beta hit'",
        WAIT,
    )
    .expect("the newest search drew");
    page.eval("window.__searchHolds.alpha(); true")
        .expect("answer alpha late");
    thread::sleep(Duration::from_millis(250));
    assert_eq!(
        page.eval("document.querySelector('.palette-option .name').textContent")
            .expect("the rows after the stale answer")
            .as_str(),
        Some("beta hit"),
        "a stale search response replaced the newer rows"
    );

    // A search that finishes during a press keeps the pressed row until the click.
    page.eval(
        "(() => { const search = document.querySelector('.palette-search'); search.value = ''; \
search.dispatchEvent(new Event('input', {bubbles: true})); return true; })()",
    )
    .expect("clear the search");
    page.wait_for(
        "[...document.querySelectorAll('.palette-option .name')].some((name) => name.textContent === 'project')",
        WAIT,
    )
    .expect("the project row");
    let point = page
        .eval(
            "(() => { const row = [...document.querySelectorAll('.palette-option')] \
.find((button) => button.querySelector('.name').textContent === 'project'); \
const rect = row.getBoundingClientRect(); return [rect.x + rect.width / 2, rect.y + rect.height / 2]; })()",
        )
        .expect("the project row point");
    let x = point[0].as_f64().expect("x");
    let y = point[1].as_f64().expect("y");
    page.call(
        "Input.dispatchMouseEvent",
        json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1}),
    )
    .expect("press the row");
    page.eval(
        "(() => { const search = document.querySelector('.palette-search'); search.value = 'hold'; \
search.dispatchEvent(new Event('input', {bubbles: true})); return true; })()",
    )
    .expect("search while pressed");
    page.wait_for("Boolean(window.__searchHolds.hold)", WAIT)
        .expect("the pressed search");
    page.eval("window.__searchHolds.hold(); true")
        .expect("answer the pressed search");
    thread::sleep(Duration::from_millis(250));
    page.call(
        "Input.dispatchMouseEvent",
        json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1}),
    )
    .expect("release the row");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("the held row clicked through");
    page.eval("window.__restoreSearchFetch(); true")
        .expect("restore fetch");

    // Find walks folded work, opens the fold, and marks the matches with the CSS highlight API.
    page.eval(
        "(() => { const details = document.createElement('details'); \
const summary = document.createElement('summary'); summary.textContent = 'Folded work'; \
const body = document.createElement('p'); body.textContent = 'needle in folded work and needle again'; \
details.append(summary, body); document.getElementById('log').append(details); return true; })()",
    )
    .expect("folded work");
    page.eval(
        "openFind(); const field = document.getElementById('findtext'); \
field.value = 'needle'; field.dispatchEvent(new Event('input', {bubbles: true})); true",
    )
    .expect("find in the folded work");
    page.wait_for(
        "document.getElementById('findcount').textContent === '1 of 2' \
&& document.querySelector('#log details').open \
&& CSS.highlights.get('find-here')?.size === 1",
        WAIT,
    )
    .expect("the folded match opened and was marked");
    page.key("g", 2).expect("next match");
    page.wait_for(
        "document.getElementById('findcount').textContent === '2 of 2'",
        WAIT,
    )
    .expect("Ctrl+G stepped");
    page.key("g", 10).expect("previous match");
    page.wait_for(
        "document.getElementById('findcount').textContent === '1 of 2'",
        WAIT,
    )
    .expect("Ctrl+Shift+G stepped back");
    page.key("Escape", 0).expect("close find");
    page.wait_for(
        "document.getElementById('findbar').hidden && document.activeElement.id === 'input' \
&& !CSS.highlights.get('find') && !CSS.highlights.get('find-here')",
        WAIT,
    )
    .expect("find closed and cleared its highlights");

    // The general shortcut router still opens Help, and typing with nothing to type into goes to the input.
    page.key("/", 2).expect("Ctrl+/");
    page.wait_for("Boolean(document.querySelector('dialog[open]'))", WAIT)
        .expect("the help dialog");
    page.key("Escape", 0).expect("close help");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("help closed");
    page.eval("document.getElementById('input').value = ''; document.activeElement?.blur(); true")
        .expect("clear the input");
    page.key("h", 0).expect("type with nothing focused");
    page.wait_for(
        "document.getElementById('input').value === 'h' \
&& document.activeElement.id === 'input'",
        WAIT,
    )
    .expect("a bare key went to the message input");

    assert!(
        page.exceptions.is_empty(),
        "JS exceptions: {:?}",
        page.exceptions
    );
    assert!(
        page.console_errors.is_empty(),
        "Console errors: {:?}",
        page.console_errors
    );
}

/// The presentation helpers now live in Rust/Wasm; this drives the real page for the parts a person
/// sees: toast timing and its button, notice and focus, theme, stored panel widths, header state,
/// reading position and a finished turn's toast.
#[test]
fn real_chrome_presentation_helpers() {
    let Some(chrome) = chrome::chrome_or_skip("presentation browser acceptance") else {
        return;
    };
    let provider = Provider::start(vec![]);
    let fixture = Fixture::start(&provider);
    let mut page = Chrome::launch(&chrome).expect("launch Chrome");
    page.navigate(&fixture.server.url).expect("navigate");
    page.wait_for("Boolean(window.FreehandApp)", WAIT)
        .expect("the loader");
    page.wait_for(
        "typeof view !== 'undefined' && Boolean(window.freehandWasm?.ready && view.overview \
&& document.querySelector('#log .welcome .welcome-brand'))",
        TURN,
    )
    .expect("the native page did not become ready");
    assert_eq!(
        page.eval("Boolean(document.querySelector('#side .resize-side[role=\"separator\"]'))")
            .expect("the resize handle"),
        json!(true)
    );
    assert_eq!(
        page.eval("readingPosition().bottom")
            .expect("the reading position"),
        json!(true)
    );

    page.eval("applyTheme('light'); true").expect("theme");
    assert_eq!(
        page.eval("document.documentElement.dataset.theme")
            .expect("the light theme"),
        json!("light")
    );
    page.eval("applyTheme('dark'); true").expect("theme");
    assert_eq!(
        page.eval("document.documentElement.dataset.theme")
            .expect("the dark theme"),
        json!("dark")
    );

    page.eval(
        "recordDiag('acceptance', 'detail'); notice('Acceptance notice', {copyDiag: true}); true",
    )
    .expect("the notice");
    page.wait_for(
        "!document.getElementById('notice').hidden \
&& document.querySelector('#notice .btn')?.textContent === 'Copy diagnostics'",
        WAIT,
    )
    .expect("the notice with its diagnostics");
    page.click("#notice .icon.close")
        .expect("dismiss the notice");
    page.wait_for(
        "document.getElementById('notice').hidden && document.activeElement.id === 'input'",
        WAIT,
    )
    .expect("the notice closed and the input has focus");

    page.eval(
        "window.__toastClicked = false; \
toast('acceptance toast', ['Open', () => { window.__toastClicked = true; }], 'done'); true",
    )
    .expect("the toast");
    page.wait_for(
        "document.querySelector('#toasts .toast .toast-mark') \
&& document.getElementById('toasts').textContent.includes('Acceptance toast')",
        WAIT,
    )
    .expect("the marked toast");
    page.click("#toasts .toast button")
        .expect("press the toast action");
    page.wait_for(
        "window.__toastClicked === true && !document.querySelector('#toasts .toast')",
        WAIT,
    )
    .expect("the toast action ran and closed it");

    page.eval("toast('timed toast'); true")
        .expect("the timed toast");
    page.wait_for("Boolean(document.querySelector('#toasts .toast'))", WAIT)
        .expect("the timed toast is there");
    page.wait_for(
        "!document.querySelector('#toasts .toast')",
        Duration::from_secs(5),
    )
    .expect("the timed toast left");

    page.eval("document.querySelector('.resize-side').focus(); true")
        .expect("focus the resize handle");
    page.key("ArrowRight", 0).expect("grow the sidebar");
    page.wait_for(
        "document.getElementById('app').style.getPropertyValue('--sidebar-width') === '284px' \
&& localStorage.getItem('freehand.sideWidth') === '284'",
        WAIT,
    )
    .expect("the sidebar width is applied and kept");
    page.key("Home", 0).expect("collapse the sidebar");
    page.wait_for(
        "document.getElementById('app').style.getPropertyValue('--sidebar-width') === '210px'",
        WAIT,
    )
    .expect("the sidebar's smallest width");

    page.eval(
        "window.__wasState = view.state; \
setState({...(view.state || {}), title: 'Header acceptance', cwd: view.cwd, project: null, busy: false}); true",
    )
    .expect("the header state");
    page.wait_for(
        "document.getElementById('title').textContent === 'Header acceptance' \
&& document.getElementById('crumb').textContent === 'No project' \
&& document.getElementById('crumb').title === view.cwd \
&& document.title === 'Header acceptance · Freehand'",
        WAIT,
    )
    .expect("the header followed the state");
    assert_eq!(
        page.eval("document.getElementById('more').disabled")
            .expect("the session menu"),
        json!(false)
    );
    page.eval("setState(window.__wasState); true")
        .expect("restore the state");

    page.eval(
        "Object.defineProperty(document, 'hasFocus', {configurable: true, value: () => true}); \
view.notify = 'system'; ended('other', 'Other chat', 'The model is done.'); true",
    )
    .expect("the finished turn");
    page.wait_for(
        "document.getElementById('toasts').textContent.includes('“Other chat” is done') \
&& Boolean(document.querySelector('#toasts .toast-mark'))",
        WAIT,
    )
    .expect("the finished turn's toast");
    page.click("#toasts .toast button")
        .expect("open the finished session");
    page.wait_for(
        "document.getElementById('notice').textContent.includes('No such session.')",
        WAIT,
    )
    .expect("the guarded open reported the missing session");

    // The inline title: a composing Enter keeps editing, Escape cancels, and the session menu is
    // composed from the sidebar's menu with the context/cost heading.
    page.eval(
        "view.session = 'presentation-fixture'; \
setState({title: 'Original title', cwd: view.cwd, project: null, busy: false, \
context_window: 200000, context_tokens: 4200}); true",
    )
    .expect("the title state");
    page.click("#title").expect("start the rename");
    page.wait_for("document.getElementById('title').isContentEditable", WAIT)
        .expect("the title is editable");
    assert_eq!(
        page.eval(
            "document.getElementById('title').dispatchEvent(new KeyboardEvent('keydown', \
{key: 'Enter', isComposing: true, bubbles: true, cancelable: true})); \
document.getElementById('title').isContentEditable"
        )
        .expect("a composing Enter"),
        json!(true)
    );
    page.key("Escape", 0).expect("cancel the rename");
    page.wait_for(
        "!document.getElementById('title').isContentEditable \
&& document.getElementById('title').textContent === 'Original title' \
&& document.activeElement.id === 'input'",
        WAIT,
    )
    .expect("the rename was cancelled");

    page.click("#more").expect("the session menu");
    page.wait_for(
        "Boolean(document.querySelector('.pop')) \
&& document.querySelector('.pop').textContent.includes('More actions…')",
        WAIT,
    )
    .expect("the session menu");
    page.eval(
        "[...document.querySelectorAll('.pop button')]\
.find((button) => button.textContent === 'More actions…').click(); true",
    )
    .expect("the more actions submenu");
    page.wait_for(
        "Boolean(document.querySelector('.pop')) \
&& document.querySelector('.pop').textContent.includes('Undo those changes') \
&& document.querySelector('.pop').textContent.includes('Copy working directory')",
        WAIT,
    )
    .expect("the more actions rows");
    assert_eq!(
        page.eval(
            "[...document.querySelectorAll('.pop button')]\
.map((button) => button.textContent).some((text) => text.includes('4.2K of 200K tokens in context'))"
        )
        .expect("the context heading"),
        json!(true)
    );
    page.key("Escape", 0).expect("close the session menu");
    page.wait_for("!document.querySelector('.pop')", WAIT)
        .expect("the menu closed");

    page.eval(
        "const block = document.createElement('div'); block.className = 'code'; \
block.innerHTML = '<div class=\"code-bar\"><button data-wrap aria-pressed=\"false\">Wrap</button>\
</div><pre><code>one long line</code></pre>'; document.getElementById('log').append(block); true",
    )
    .expect("a code block");
    page.click("#log .code [data-wrap]")
        .expect("wrap the block");
    page.wait_for(
        "document.querySelector('#log .code').classList.contains('wrap') \
&& document.querySelector('#log .code [data-wrap]').getAttribute('aria-pressed') === 'true'",
        WAIT,
    )
    .expect("the block wrapped in place");
    page.eval("view.session = null; setState(null); true")
        .expect("restore the session");

    assert!(
        page.exceptions.is_empty(),
        "JS exceptions: {:?}",
        page.exceptions
    );
    assert!(
        page.console_errors.is_empty(),
        "Console errors: {:?}",
        page.console_errors
    );
}
