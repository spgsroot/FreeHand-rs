//! Real Chrome acceptance for the page's menu and dialog primitives now owned by `app_dialogs_wasm`:
//! DOM-node menu labels and type-ahead, focus return on Escape, click-outside cleanup, ask/confirm text
//! and field Escape, stacked dialogs over Settings, backdrop drag and pointer-id rules, and the picture
//! dialog. The model is a scripted localhost Responses provider; Chrome uses a temporary profile.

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

struct Fixture {
    _root: tempfile::TempDir,
    server: NativeServer,
}

impl Fixture {
    fn start(provider: &Provider) -> Self {
        let root = tempfile::Builder::new()
            .prefix("freehand-dialogs-browser-")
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

fn pointer(page: &mut Chrome, kind: &str, x: f64, y: f64) {
    page.call(
        "Input.dispatchMouseEvent",
        json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1}),
    )
    .expect("a real pointer event");
}

fn click_text(page: &mut Chrome, selector: &str, text: &str) {
    page.eval(&format!(
        "(() => {{ const button = [...document.querySelectorAll({selector})]\
.find((node) => node.textContent.trim() === {text:?}); if (!button) return false; \
button.click(); return true; }})()",
        selector = json!(selector),
        text = text,
    ))
    .expect("find the menu action");
}

#[test]
fn real_chrome_menus_and_dialogs() {
    let Some(chrome) = chrome::chrome_or_skip("dialog browser acceptance") else {
        return;
    };
    let provider = Provider::start(vec![Reply::Response(response(vec![message(
        "Dialog fixture reply.",
    )]))]);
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

    // The workspace menu's labels are DOM nodes, as panels.js supplies them; type-ahead reads them.
    page.click(".workspace-menu").expect("the workspace menu");
    page.wait_for(
        "Boolean(document.querySelector('.pop.workspace-overview .overview-row .menu-label'))",
        WAIT,
    )
    .expect("the DOM-node menu labels");
    let roles = page
        .eval(
            "(() => { const pop = document.querySelector('.pop'); \
return pop?.getAttribute('role') === 'menu' \
&& [...pop.querySelectorAll('button')].every((b) => b.getAttribute('role') === 'menuitem'); })()",
        )
        .expect("the menu roles");
    assert_eq!(roles, Value::Bool(true));
    page.wait_for(
        "document.activeElement === document.querySelector('.pop')",
        WAIT,
    )
    .expect("the menu takes focus");
    page.key("f", 0).expect("type-ahead");
    page.wait_for(
        "document.activeElement?.querySelector('.menu-label')?.textContent === 'Files'",
        WAIT,
    )
    .expect("the type-ahead focus");
    page.key("Escape", 0).expect("leave menu");
    page.wait_for(
        "!document.querySelector('.pop') && document.activeElement === document.querySelector(\
'.workspace-menu')",
        WAIT,
    )
    .expect("Escape returns to the trigger");
    page.click(".workspace-menu").expect("reopen the menu");
    page.wait_for("Boolean(document.querySelector('.pop'))", WAIT)
        .expect("the reopened menu");
    page.click(".workspace-menu").expect("the same trigger");
    page.wait_for("!document.querySelector('.pop')", WAIT)
        .expect("the trigger closes its menu");
    page.click(".workspace-menu").expect("open again");
    page.wait_for("Boolean(document.querySelector('.pop'))", WAIT)
        .expect("the menu before an outside press");
    pointer(&mut page, "mousePressed", 4.0, 4.0);
    pointer(&mut page, "mouseReleased", 4.0, 4.0);
    page.wait_for("!document.querySelector('.pop')", WAIT)
        .expect("the outside press closed the menu");

    // A conversation gives the session menu, askText and confirmDialog their real callers.
    page.enter_text("hello dialogs", false).expect("type");
    page.key("Enter", 0).expect("send");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .choices button:first-child'))",
        WAIT,
    )
    .expect("the trust dialog");
    page.click("dialog[open] .choices button:first-child")
        .expect("trust");
    page.wait_for(
        "document.querySelectorAll('.you').length === 1 && view.state && !view.state.busy",
        TURN,
    )
    .expect("the reply");

    page.click("#more").expect("open the session menu");
    page.wait_for("Boolean(document.querySelector('.pop'))", WAIT)
        .expect("the session menu");
    click_text(&mut page, ".pop button", "Rename");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] input')) \
&& document.activeElement === document.querySelector('dialog[open] input')",
        WAIT,
    )
    .expect("askText focuses its field");
    page.key("Escape", 0).expect("leave the field");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open]')) \
&& document.activeElement !== document.querySelector('dialog[open] input')",
        WAIT,
    )
    .expect("the first Escape leaves the field");
    page.eval("document.querySelector('dialog[open] input').focus(); true")
        .expect("refocus the field");
    page.key("Escape", 0).expect("close the dialog");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("the second Escape closes askText");

    page.click("#more").expect("open the session menu again");
    page.wait_for("Boolean(document.querySelector('.pop'))", WAIT)
        .expect("the session menu again");
    click_text(&mut page, ".pop button", "Rename");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] input'))",
        WAIT,
    )
    .expect("askText again");
    page.eval(
        "(() => { const field = document.querySelector('dialog[open] input'); \
field.focus(); field.select(); return true; })()",
    )
    .expect("select the field");
    page.insert_text("Renamed dialog title")
        .expect("type a title");
    page.key("Enter", 0).expect("submit askText");
    page.wait_for(
        "!document.querySelector('dialog[open]') \
&& document.getElementById('title').textContent === 'Renamed dialog title'",
        WAIT,
    )
    .expect("askText's answer reaches the page");

    page.click("#more")
        .expect("open the session menu for the question");
    page.wait_for("Boolean(document.querySelector('.pop'))", WAIT)
        .expect("the session menu for the question");
    click_text(&mut page, ".pop button", "Delete");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .btn.danger'))",
        WAIT,
    )
    .expect("the confirm dialog");
    page.key("Escape", 0).expect("cancel the question");
    page.wait_for(
        "!document.querySelector('dialog[open]') && Boolean(view.session)",
        WAIT,
    )
    .expect("Escape left the conversation alone");

    // Settings stays open under a question it asks; the question is a stacked dialog of its own.
    page.click("#settings").expect("open settings");
    page.wait_for(
        "document.getElementById('dialog').open \
&& document.getElementById('dialog').classList.contains('settings')",
        WAIT,
    )
    .expect("settings");
    page.eval(
        "window.stackedValue = 'pending'; openDialog((box, done) => { \
box.setAttribute('aria-label', 'Stacked test'); \
const close = document.createElement('button'); close.textContent = 'close'; \
close.addEventListener('click', () => done('closed')); box.append(close); }, ''); true",
    )
    .expect("open a stacked dialog");
    page.wait_for(
        "document.querySelectorAll('dialog[open]').length === 2 \
&& Boolean(document.querySelector('dialog[open].stacked'))",
        WAIT,
    )
    .expect("the stacked dialog");
    pointer(&mut page, "mousePressed", 4.0, 4.0);
    page.call(
        "Input.dispatchMouseEvent",
        json!({"type": "mouseMoved", "x": 80.0, "y": 80.0, "button": "left", "buttons": 1}),
    )
    .expect("drag");
    pointer(&mut page, "mouseReleased", 80.0, 80.0);
    page.wait_for(
        "document.querySelectorAll('dialog[open]').length === 2",
        WAIT,
    )
    .expect("a drag does not dismiss");
    page.eval(
        "(() => { const top = document.querySelector('dialog[open].stacked'); \
top.dispatchEvent(new PointerEvent('pointerdown', {pointerId: 1, button: 0, clientX: 2, clientY: 2, \
bubbles: true})); \
top.dispatchEvent(new PointerEvent('pointerup', {pointerId: 2, button: 0, clientX: 2, clientY: 2, \
bubbles: true})); return true; })()",
    )
    .expect("different pointer ids");
    page.wait_for(
        "document.querySelectorAll('dialog[open]').length === 2",
        WAIT,
    )
    .expect("a different pointer id does not dismiss");
    pointer(&mut page, "mousePressed", 4.0, 4.0);
    pointer(&mut page, "mouseReleased", 4.0, 4.0);
    page.wait_for(
        "document.querySelectorAll('dialog[open]').length === 1 \
&& !document.querySelector('dialog.stacked') \
&& document.getElementById('dialog').open",
        WAIT,
    )
    .expect("the top dialog closed and settings stayed");
    page.wait_for(
        "document.getElementById('dialog').contains(document.activeElement)",
        WAIT,
    )
    .expect("focus returns into settings");
    page.key("Escape", 0).expect("close settings");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("settings closed");

    // The image viewer is an outside caller with its own picture class; its controls do not dismiss it.
    page.eval("showPicture('favicon.svg', 'Freehand'); true")
        .expect("open the picture");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open].picture'))",
        WAIT,
    )
    .expect("the picture dialog");
    page.wait_for(
        "(() => { const button = document.querySelector('dialog[open] .picture-fit'); \
if (!button || !button.checkVisibility()) return false; \
const box = button.getBoundingClientRect(); \
const at = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2); \
return button.contains(at); })()",
        WAIT,
    )
    .expect("the picture control is on screen");
    let point = page
        .eval(
            "(() => { const button = document.querySelector('dialog[open] .picture-fit'); \
const box = button.getBoundingClientRect(); \
return [box.x + box.width / 2, box.y + box.height / 2]; })()",
        )
        .expect("the picture control's point");
    let x = point[0].as_f64().expect("x");
    let y = point[1].as_f64().expect("y");
    page.call(
        "Input.dispatchMouseEvent",
        json!({"type": "mouseMoved", "x": x, "y": y}),
    )
    .expect("move to the picture control");
    pointer(&mut page, "mousePressed", x, y);
    pointer(&mut page, "mouseReleased", x, y);
    page.wait_for(
        "Boolean(document.querySelector('dialog[open].picture'))",
        WAIT,
    )
    .expect("a control press keeps the picture");
    page.key("Escape", 0).expect("close the picture");
    page.wait_for("!document.querySelector('dialog[open]')", WAIT)
        .expect("the picture closed");

    assert!(
        page.exceptions.is_empty(),
        "JS exceptions: {:?}",
        page.exceptions
    );
    assert!(
        page.console_errors.is_empty(),
        "console errors: {:?}",
        page.console_errors
    );
    assert_eq!(provider.request_count(), 1);
}
