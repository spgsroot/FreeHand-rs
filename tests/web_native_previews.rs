//! Real Chrome acceptance for the browser-owned file preview, changes, undo, rewind and context paths.
//!
//! A scripted localhost Responses provider writes a real file through the bash tool, so the changes
//! drawer, its confirmed undo and a confirmed rewind run through the page's own controls. Chrome uses a
//! temporary profile and the server a temporary home and project: no real profile or model API is touched.

#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[path = "support/chrome.rs"]
mod chrome;
#[path = "support/provider.rs"]
mod provider;

use chrome::Chrome;
use provider::{Provider, Reply, call, message, response};

const WAIT: Duration = Duration::from_secs(20);
const TURN: Duration = Duration::from_secs(40);

struct Fixture {
    _root: tempfile::TempDir,
    server: NativeServer,
    project: PathBuf,
}

impl Fixture {
    fn start(provider: &Provider) -> Self {
        let root = tempfile::Builder::new()
            .prefix("freehand-previews-browser-")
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
            "# Preview fixture\n\n![pixel](pixel.png)\n",
        )
        .expect("readme");
        fs::write(
            project.join("notes.md"),
            "# Second preview\n\nOther body.\n",
        )
        .expect("notes");
        fs::write(
            project.join("pixel.png"),
            [
                137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0,
                1, 8, 4, 0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 252,
                255, 31, 0, 2, 235, 1, 245, 105, 118, 157, 116, 0, 0, 0, 0, 73, 69, 78, 68, 174,
                66, 96, 130,
            ],
        )
        .expect("pixel");
        let server = NativeServer::start(&home, &project);
        Self {
            _root: root,
            server,
            project,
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

fn send(page: &mut Chrome, text: &str) {
    page.enter_text(text, false).expect("type the message");
    page.key("Enter", 0).expect("send the message");
}

fn wait_idle(page: &mut Chrome, turns: usize) {
    page.wait_for(
        &format!(
            "document.querySelectorAll('.you').length === {turns} \
             && view.state && !view.state.busy && !view.state.elsewhere"
        ),
        TURN,
    )
    .expect("the turn to finish");
}

#[test]
fn real_chrome_native_drop_attaches_contents_once_and_inserts_shift_path() {
    let Some(chrome) = chrome::chrome_or_skip("desktop drop browser acceptance") else {
        return;
    };
    let provider = Provider::start(Vec::new());
    let fixture = Fixture::start(&provider);
    let mut page = Chrome::launch(&chrome).expect("launch Chrome");
    page.call(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({"source": r#"
            window.dropListeners = [];
            window.dropReads = [];
            window.addEventListener('freehand:wasm-ready', () => {
                dropListeners.forEach(drop => drop(['/tmp/notes.txt'], false));
            }, {once: true});
            window.freehandDesktop = {
                onDrop(callback) { dropListeners.push(callback); return () => {}; },
                async dropFile(path, read) {
                    dropReads.push([path, read]);
                    return {name: path.split('/').pop(), size: 5,
                            type: 'text/plain', data: read ? 'Tm90ZXM=' : null};
                },
                pathFor(file) { return file.path || ''; },
            };
        "#}),
    )
    .expect("install the Tauri bridge stand-in before startup");
    page.navigate(&fixture.server.url).expect("navigate");
    page.wait_for("Boolean(window.freehandComposer && view.overview)", WAIT)
        .expect("the composer and workspace to be ready");

    page.wait_for(
        "document.querySelector('#thumbs .file [data-remove-file]') && !freehandComposer.pending_attachments()",
        WAIT,
    )
    .expect("the text contents to become a composer attachment");
    assert_eq!(
        page.eval("[...document.querySelectorAll('#thumbs .file [data-remove-file]')].map(e => e.ariaLabel)")
            .expect("read completed attachments"),
        json!(["Remove notes.txt"])
    );

    page.eval("dropListeners.forEach(drop => drop(['/tmp/shift.txt'], true)); true")
        .expect("dispatch one Shift-drop");
    page.wait_for(
        "document.getElementById('input').value.includes('/tmp/shift.txt')",
        WAIT,
    )
    .expect("the local path to be inserted in the draft");
    assert_eq!(
        page.eval("dropReads").expect("authorized bridge calls"),
        json!([["/tmp/notes.txt", true], ["/tmp/shift.txt", false]])
    );
    assert!(
        page.exceptions.is_empty(),
        "JS exceptions: {:?}",
        page.exceptions
    );
}

#[test]
fn real_chrome_preview_changes_undo_rewind_acceptance() {
    let Some(chrome) = chrome::chrome_or_skip("preview/change browser acceptance") else {
        return;
    };
    let provider = Provider::start(vec![
        Reply::Response(response(vec![call("printf 'one\\n' > note.txt")])),
        Reply::Response(response(vec![message("Wrote the note.")])),
        Reply::Response(response(vec![call("printf 'two\\n' >> note.txt")])),
        Reply::Response(response(vec![message("Wrote it again.")])),
        Reply::Response(response(vec![message("Context turn.")])),
    ]);
    let fixture = Fixture::start(&provider);
    let mut page = Chrome::launch(&chrome).expect("launch Chrome");
    page.navigate(&fixture.server.url).expect("navigate");
    page.wait_for(
        "Boolean(window.freehandWasm && window.freehandWasm.ready && window.freehandComposer \
&& window.FreehandApp.previews && document.getElementById('app'))",
        TURN,
    )
    .expect("the native page did not become ready");
    page.wait_for("Boolean(view.overview)", WAIT)
        .expect("the workspace overview did not load");
    // A turn writes a file through the real bash tool; the changes drawer and undo use that checkpoint.
    send(&mut page, "write note");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .choices button:first-child'))",
        WAIT,
    )
    .expect("the trust dialog");
    page.click("dialog[open] .choices button:first-child")
        .expect("trust the folder");
    wait_idle(&mut page, 1);
    assert_eq!(
        fs::read_to_string(fixture.project.join("note.txt")).expect("the written note"),
        "one\n"
    );
    // A file preview opens in a tab; a second file gets its own tab and the tabs switch without reloading.
    page.eval("previewFile(view.session, 'readme.md')")
        .expect("preview readme");
    page.wait_for(
        "document.querySelector('.preview-markdown h1')?.textContent === 'Preview fixture'",
        WAIT,
    )
    .expect("the markdown preview");
    page.wait_for(
        "Boolean(document.querySelector('.file-preview:not([hidden]) img.md-img[src]'))",
        WAIT,
    )
    .expect("the preview image");
    page.eval("previewFile(view.session, 'notes.md')")
        .expect("preview notes");
    page.wait_for(
        "document.querySelectorAll('.file-tab').length === 2 \
         && document.querySelector('.file-preview:not([hidden]) .preview-markdown h1')?.textContent \
            === 'Second preview'",
        WAIT,
    )
    .expect("the second preview tab");
    page.click(".file-tab:first-child .tab-name")
        .expect("switch to the first tab");
    page.wait_for(
        "document.querySelector('.file-tab.current .tab-name')?.id === \
         document.querySelector('.file-tab .tab-name')?.id \
         && document.querySelector('.file-preview:not([hidden]) .preview-markdown h1')?.textContent \
            === 'Preview fixture'",
        WAIT,
    )
    .expect("the first tab is shown again");
    page.eval("document.querySelectorAll('.file-tab')[1].querySelector('.icon').click(); true")
        .expect("close the second tab");
    page.wait_for("document.querySelectorAll('.file-tab').length === 1", WAIT)
        .expect("the closed tab");

    // The markdown image is a real button into the shared viewer; a wheel changes the zoom, Escape closes it.
    page.click(".preview-markdown img.md-img")
        .expect("open the picture");
    page.wait_for(
        "Boolean(document.querySelector('dialog.picture[open]')) \
         && document.querySelector('dialog.picture img')?.naturalWidth === 1 \
         && document.activeElement === document.querySelector('dialog.picture')",
        WAIT,
    )
    .expect("the picture viewer and its modal focus");
    page.wait_for(
        "document.querySelector('.picture-scale')?.textContent !== '—'",
        WAIT,
    )
    .expect("the picture's painted scale");
    let before = page
        .eval("document.querySelector('.picture-scale')?.textContent")
        .expect("the zoom label");
    page.eval(
        "document.querySelector('.picture-stage').dispatchEvent(new WheelEvent('wheel', \
{deltaY: -240, clientX: 220, clientY: 220, bubbles: true, cancelable: true})); true",
    )
    .expect("zoom the picture");
    let after = page
        .eval("document.querySelector('.picture-scale')?.textContent")
        .expect("the zoom label after the wheel");
    assert_ne!(
        before, after,
        "the wheel did not change the picture's scale"
    );
    page.key("Escape", 0).expect("close the picture");
    page.wait_for("!document.querySelector('dialog.picture[open]')", WAIT)
        .expect("the picture closed");

    page.eval("showChanges()").expect("open changes");
    page.wait_for(
        "Boolean(document.querySelector('.d-file[data-path=\"note.txt\"]')) \
         && Boolean(document.querySelector('.undo-these'))",
        WAIT,
    )
    .expect("the changed file in the drawer");
    page.eval("document.querySelector('.undo-these').click(); true")
        .expect("ask to undo");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .files-list')) \
         && document.querySelector('dialog[open] .files-list').textContent.includes('note.txt')",
        WAIT,
    )
    .expect("the undo confirmation lists the file");
    page.click("dialog[open] button.btn.ink")
        .expect("confirm the undo");
    page.wait_for("!document.querySelector('dialog[open]')", TURN)
        .expect("the undo dialog closes");
    let deadline = Instant::now() + TURN;
    while fixture.project.join("note.txt").exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !fixture.project.join("note.txt").exists(),
        "undo left the written file behind"
    );

    // A second turn changes the same file; the conversation's rewind control previews and confirms it.
    send(&mut page, "write note again");
    wait_idle(&mut page, 2);
    assert_eq!(
        fs::read_to_string(fixture.project.join("note.txt")).expect("the second note"),
        "two\n"
    );
    page.eval("[...document.querySelectorAll('.you .back')].at(-1).click(); true")
        .expect("open the rewind dialog");
    page.wait_for(
        "Boolean(document.querySelector('dialog.rewind-dialog[open]')) \
         && document.querySelectorAll('.rewind-file .file-name').length === 1 \
         && document.querySelector('.rewind-file .file-name').textContent === 'note.txt'",
        TURN,
    )
    .expect("the rewind file preview");
    page.eval(
        "(() => { const box = document.querySelector('dialog.rewind-dialog'); \
return !box.querySelector('input[name=\"revert-files\"]').disabled \
  && box.querySelector('input[name=\"revert-files\"]').checked; })()",
    )
    .expect("the revert choice");
    page.click("dialog.rewind-dialog .rewind-confirm")
        .expect("confirm the rewind");
    page.wait_for(
        "!document.querySelector('dialog[open]') && document.querySelectorAll('.you').length === 1",
        TURN,
    )
    .expect("the rewound conversation");
    assert!(
        !fixture.project.join("note.txt").exists(),
        "rewind did not put the file back as it was before the second message"
    );

    // A background changes refresh must not cancel the context drawer the user requested.
    page.eval("showChanges()").expect("open changes again");
    page.eval(
        r#"(() => {
const fetch = window.fetch;
const gate = new Promise((resolve) => { window.releaseContext = resolve; });
window.fetch = (url, opts) => {
    const response = fetch(url, opts);
    if (!String(url).endsWith('/context')) return response;
    window.fetch = fetch;
    window.contextRequested = true;
    return response.then((value) => gate.then(() => value));
};
window.pendingContext = showContext();
return true;
})()"#,
    )
    .expect("open the context view with a delayed response");
    page.wait_for("window.contextRequested === true", WAIT)
        .expect("the context request is in flight");
    page.eval("showChanges(null, null, true)")
        .expect("a background changes refresh");
    page.eval("window.releaseContext(); window.pendingContext")
        .expect("release the context response");
    page.wait_for(
        "Boolean(document.querySelector('#drawer-body .strip i')) \
         && Boolean(document.querySelector('#drawer-body table.items tr'))",
        WAIT,
    )
    .expect("the model's context");
    assert_eq!(
        page.eval("document.querySelector('#drawer-title').textContent")
            .expect("the context title")
            .as_str(),
        Some("The model's context")
    );
    page.eval("closeDrawer(); true").expect("close the drawer");
    page.wait_for("document.getElementById('drawer').hidden", WAIT)
        .expect("the drawer closed");

    // A branch starts a new conversation from the chosen message without calling the model.
    let before = page.eval("view.session").expect("the current session");
    page.eval("branch(0)").expect("branch the conversation");
    let after = page.eval("view.session").expect("the branched session");
    assert_ne!(before, after, "branch did not open a new conversation");
    page.wait_for(
        "document.getElementById('toasts').textContent.includes('Branched into a new chat')",
        WAIT,
    )
    .expect("the branch notice");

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
}
