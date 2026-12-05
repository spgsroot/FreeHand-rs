//! Real Chrome acceptance for the sidebar and project area now owned by `app_sidebar_wasm`: project
//! and session rows, folds kept across reloads, search, session menus and their pin/archive/delete/undo
//! actions, the welcome page's project picker, adding and removing projects, and the narrow overlay.
//! The page talks to a native server with a temporary profile; no model or provider is involved.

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

use chrome::Chrome;

const WAIT: Duration = Duration::from_secs(20);

struct Fixture {
    _root: tempfile::TempDir,
    home: std::path::PathBuf,
    server: NativeServer,
    project_one: String,
    project_two: String,
    project_new: String,
}

impl Fixture {
    fn start() -> Self {
        let root = tempfile::Builder::new()
            .prefix("freehand-sidebar-browser-")
            .tempdir()
            .expect("a temporary profile");
        let home = root.path().join("home");
        let one = root.path().join("project-one");
        let two = root.path().join("project-two");
        let new = root.path().join("project-new");
        let loose = root.path().join("loose-folder");
        for folder in [&home, &one, &two, &new, &loose] {
            fs::create_dir_all(folder).expect("a folder");
        }
        let mut added = Vec::new();
        for index in 3..=8 {
            let folder = root.path().join(format!("project-{index}"));
            fs::create_dir_all(&folder).expect("an extra project");
            added.push(json!(folder.to_string_lossy()));
        }
        fs::write(
            home.join("auth.json"),
            json!({"api_keys": {"OPENAI_API_KEY": "sk-fixture-not-real"}}).to_string(),
        )
        .expect("auth");
        fs::write(
            home.join("config.json"),
            json!({
                "provider": "openai-responses",
                "model": "fixture-model",
                "session_titles": "off",
                "web_projects": {"added": added, "hidden": []},
            })
            .to_string(),
        )
        .expect("config");
        let one = fs::canonicalize(&one).expect("the project path");
        let two = fs::canonicalize(&two).expect("the second project path");
        let new = fs::canonicalize(&new).expect("the new project path");
        let loose = fs::canonicalize(&loose).expect("the loose folder");
        for index in 0..8 {
            add_session(
                &home,
                &format!("p1-{index}"),
                &one,
                Some(&one),
                &format!(
                    "Alpha {}",
                    [
                        "one", "two", "three", "four", "five", "six", "seven", "eight"
                    ][index]
                ),
                100.0 + index as f64,
                false,
            );
        }
        add_session(&home, "p2-a", &two, Some(&two), "Beta one", 200.0, false);
        add_session(&home, "loose-a", &loose, None, "Loose live", 150.0, false);
        let server = NativeServer::start(&home, &one);
        Self {
            _root: root,
            home,
            server,
            project_one: one.to_string_lossy().into_owned(),
            project_two: two.to_string_lossy().into_owned(),
            project_new: new.to_string_lossy().into_owned(),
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

fn add_session(
    home: &Path,
    id: &str,
    cwd: &Path,
    project: Option<&Path>,
    title: &str,
    asked: f64,
    pinned: bool,
) {
    let dir = home.join("sessions").join(id);
    fs::create_dir_all(&dir).expect("a session folder");
    let project = project
        .map(|project| json!(project.to_string_lossy()))
        .unwrap_or(Value::Null);
    let record = json!({
        "id": id,
        "cwd": cwd.to_string_lossy(),
        "project": project,
        "interactive": true,
        "title": title,
        "pinned": pinned,
    });
    fs::write(dir.join("session.json"), format!("{record}\n")).expect("the session record");
    fs::write(
        dir.join("messages.json"),
        format!("{}\n", json!([{"time": asked}])),
    )
    .expect("the session times");
}

fn project_section(name: &str) -> String {
    format!(
        "[...document.querySelectorAll('#project-list .proj')]\
.find((section) => section.querySelector('.proj-head .name')?.textContent === {})",
        json!(name)
    )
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

fn open_row_menu(page: &mut Chrome, selector: &str, title: &str) {
    page.eval(&format!(
        "(() => {{ const row = [...document.querySelectorAll({selector})]\
.find((row) => row.querySelector('.name')?.textContent === {title:?}); \
if (!row) return false; \
row.dispatchEvent(new MouseEvent('contextmenu', {{bubbles: true, cancelable: true, view: window}})); \
return true; }})()",
        selector = json!(selector),
        title = title,
    ))
    .expect("open the row's menu");
}

fn wait_ready(page: &mut Chrome) {
    page.wait_for(
        "Boolean(window.freehandWasm?.ready && window.FreehandApp?.Projects \
&& window.freehandSidebar && document.getElementById('projects'))",
        WAIT,
    )
    .expect("the native page did not become ready");
    page.wait_for("Boolean(view.overview)", WAIT)
        .expect("the workspace overview did not load");
}

#[test]
fn real_chrome_sidebar_and_projects() {
    let Some(chrome) = chrome::chrome_or_skip("sidebar browser acceptance") else {
        return;
    };
    let fixture = Fixture::start();
    let mut page = Chrome::launch(&chrome).expect("launch Chrome");
    page.navigate(&fixture.server.url).expect("navigate");
    wait_ready(&mut page);

    let one = project_section("project-one");
    let two = project_section("project-two");
    assert_eq!(
        page.eval(&format!(
            "({one})?.querySelectorAll(':scope > .row').length"
        ))
        .expect("the project's rows"),
        json!(6),
        "the latest six rows are listed first"
    );
    assert_eq!(
        page.eval(&format!("({one})?.querySelector('.all')?.textContent"))
            .expect("the show-more label"),
        json!("Show 2 more")
    );
    assert_eq!(
        page.eval(&format!(
            "({one})?.querySelector('.proj-head')?.getAttribute('role')"
        ))
        .expect("the project head's role"),
        json!("button")
    );
    page.eval(&format!("({one})?.querySelector('.all')?.click(); true"))
        .expect("show every session");
    page.wait_for(
        &format!("({one})?.querySelectorAll(':scope > .row').length === 8"),
        WAIT,
    )
    .expect("Show more loads the rest from the server");
    assert_eq!(
        page.eval(&format!("({one})?.querySelector('.all')?.textContent"))
            .expect("the show-fewer label"),
        json!("Show fewer")
    );

    // A folded project and a folded section are kept for the next visit through the Rust module.
    page.eval(&format!(
        "({one})?.querySelector('.proj-head')?.click(); true"
    ))
    .expect("fold the project");
    page.wait_for(&format!("!({one})?.classList.contains('open')"), WAIT)
        .expect("the project folded");
    page.wait_for(
        &format!(
            "JSON.parse(localStorage.getItem('folded') || '[]').includes({})",
            json!(fixture.project_one)
        ),
        WAIT,
    )
    .expect("the fold is kept");
    page.navigate(&fixture.server.url).expect("reload");
    wait_ready(&mut page);
    let one = project_section("project-one");
    page.wait_for(&format!("!({one})?.classList.contains('open')"), WAIT)
        .expect("the project is folded after the reload");
    page.eval(&format!(
        "({one})?.querySelector('.proj-head')?.click(); true"
    ))
    .expect("unfold the project");
    page.wait_for(&format!("({one})?.classList.contains('open')"), WAIT)
        .expect("the project opened");
    page.eval("document.querySelector('#projects .side-head').click(); true")
        .expect("fold the projects section");
    page.wait_for(
        "document.getElementById('projects').classList.contains('folded') \
&& document.querySelector('#projects .side-head').getAttribute('aria-expanded') === 'false'",
        WAIT,
    )
    .expect("the section folded");
    page.navigate(&fixture.server.url).expect("reload again");
    wait_ready(&mut page);
    page.wait_for(
        "document.getElementById('projects').classList.contains('folded')",
        WAIT,
    )
    .expect("the section fold is kept");
    page.eval("document.querySelector('#projects .side-head').click(); true")
        .expect("unfold the projects section");
    page.wait_for(
        "!document.getElementById('projects').classList.contains('folded')",
        WAIT,
    )
    .expect("the section opened");

    // The session's own menu: pin, archive, and search finding the archived session again.
    open_row_menu(&mut page, "#project-list .row", "Alpha two");
    page.wait_for("Boolean(document.querySelector('.pop button'))", WAIT)
        .expect("the session menu");
    assert_eq!(
        page.eval(
            "[...document.querySelectorAll('.pop button')].every((b) => \
b.getAttribute('role') === 'menuitem')"
        )
        .expect("the menu roles"),
        json!(true)
    );
    click_text(&mut page, ".pop button", "Pin to the top");
    page.wait_for(
        "view.overview.pinned.some((session) => session.id === 'p1-1')",
        WAIT,
    )
    .expect("the pin reached the overview");
    page.wait_for(
        "[...document.querySelectorAll('#toasts .toast')].some((toast) => \
toast.textContent.toLowerCase().includes('pinned to the top'))",
        WAIT,
    )
    .expect("the pin's toast");
    open_row_menu(&mut page, "#project-list .row", "Alpha two");
    page.wait_for("Boolean(document.querySelector('.pop button'))", WAIT)
        .expect("the session menu again");
    click_text(&mut page, ".pop button", "Archive");
    page.wait_for(
        "!view.overview.projects.find((p) => p.path === 'project-one')?.sessions?.length",
        Duration::from_millis(500),
    )
    .ok();
    page.wait_for(
        "view.overview.pinned.every((session) => session.id !== 'p1-1') && view.overview.projects\
.reduce((all, p) => all.concat(p.sessions || []), []).every((session) => session.id !== 'p1-1')",
        WAIT,
    )
    .expect("the archived session left both lists");
    page.eval(
        "(() => { const find = document.getElementById('find'); \
find.value = 'Alpha two'; \
find.dispatchEvent(new Event('input', {bubbles: true})); return true; })()",
    )
    .expect("search for the archived session");
    page.wait_for(
        "document.querySelector('#session-search .row .name')?.textContent === 'Alpha two' \
&& !document.getElementById('session-search').hidden",
        WAIT,
    )
    .expect("search finds the archived session");
    open_row_menu(&mut page, "#session-search .row", "Alpha two");
    page.wait_for("Boolean(document.querySelector('.pop button'))", WAIT)
        .expect("the search row's menu");
    click_text(&mut page, ".pop button", "Unarchive");
    page.wait_for(
        "view.overview.projects.reduce((all, p) => all.concat(p.sessions || []), [])\
.some((session) => session.id === 'p1-1')",
        WAIT,
    )
    .expect("the unarchived session is back");
    page.eval(
        "(() => { const find = document.getElementById('find'); find.value = ''; \
find.dispatchEvent(new Event('input', {bubbles: true})); return true; })()",
    )
    .expect("clear the search");

    // Delete asks first and moves the session to the trash.
    page.wait_for(
        "[...document.querySelectorAll('#project-list .row')].some((row) => \
row.querySelector('.name')?.textContent === 'Alpha three')",
        WAIT,
    )
    .expect("the project rows are back after the search");
    open_row_menu(&mut page, "#project-list .row", "Alpha three");
    page.wait_for("Boolean(document.querySelector('.pop button'))", WAIT)
        .expect("the session menu for delete");
    click_text(&mut page, ".pop button", "Delete");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] .btn.danger'))",
        WAIT,
    )
    .expect("the delete question");
    click_text(&mut page, "dialog[open] button", "Delete");
    page.wait_for(
        "[...document.querySelectorAll('#toasts .toast')]\
.some((toast) => toast.textContent.toLowerCase().includes('moved to the trash'))",
        WAIT,
    )
    .expect("the delete toast");
    page.wait_for(
        "view.overview.projects.reduce((all, p) => all.concat(p.sessions || []), [])\
.every((session) => session.id !== 'p1-2')",
        WAIT,
    )
    .expect("the session left the list");
    assert_eq!(
        page.eval(
            "[...document.querySelectorAll('#toasts .toast button')]\
.some((button) => button.textContent.trim() === 'Undo')"
        )
        .expect("the delete toast keeps its Undo"),
        json!(true)
    );
    assert!(
        fixture.home.join("trash/p1-2/session.json").is_file(),
        "the deleted session is in the trash folder"
    );

    // The welcome page's project picker searches and switches projects.
    page.wait_for(
        "Boolean(document.querySelector('.welcome .chip.where'))",
        WAIT,
    )
    .expect("the welcome project chip");
    page.click(".welcome .chip.where")
        .expect("open the project picker");
    page.wait_for(
        "Boolean(document.querySelector('.pop.projects-menu input[type=\"search\"]'))",
        WAIT,
    )
    .expect("the picker's search");
    page.eval("document.querySelector('.pop.projects-menu input').focus(); true")
        .expect("focus the picker's search");
    page.insert_text("project-two")
        .expect("type in the picker's search");
    page.wait_for(
        "document.querySelectorAll('.pop.projects-menu .project-list button').length === 1",
        WAIT,
    )
    .expect("one matching project");
    page.key("Enter", 0).expect("choose the project");
    page.wait_for(
        &format!(
            "view.cwd === {} && !document.querySelector('.pop.projects-menu')",
            json!(fixture.project_two)
        ),
        WAIT,
    )
    .expect("the project switch");
    page.wait_for(
        "document.querySelector('.welcome .chip.where')?.textContent.includes('project-two')",
        WAIT,
    )
    .expect("the welcome names the chosen project");

    // Add a project through the page's askText, then remove it from its own menu.
    page.click("#add-project").expect("add a project");
    page.wait_for(
        "Boolean(document.querySelector('dialog[open] input'))",
        WAIT,
    )
    .expect("the add-project question");
    page.eval(&format!(
        "(() => {{ const field = document.querySelector('dialog[open] input'); \
field.value = {}; field.dispatchEvent(new Event('input', {{bubbles: true}})); return true; }})()",
        json!(fixture.project_new)
    ))
    .expect("type the folder");
    click_text(&mut page, "dialog[open] button", "Add");
    page.wait_for(
        &format!("Boolean({})", project_section("project-new")),
        WAIT,
    )
    .expect("the added project is listed");
    page.eval(&format!(
        "(() => {{ const head = ({})?.querySelector('.proj-head'); \
if (!head) return false; \
head.dispatchEvent(new MouseEvent('contextmenu', {{bubbles: true, cancelable: true, view: window}})); \
return true; }})()",
        project_section("project-new")
    ))
    .expect("the project's menu");
    page.wait_for("Boolean(document.querySelector('.pop button'))", WAIT)
        .expect("the project menu");
    click_text(&mut page, ".pop button", "Remove from the sidebar");
    page.wait_for(
        &format!("!Boolean({})", project_section("project-new")),
        WAIT,
    )
    .expect("the project left the sidebar");
    page.wait_for(
        "[...document.querySelectorAll('#toasts .toast')].some((toast) => \
toast.textContent.toLowerCase().includes('removed from the sidebar'))",
        WAIT,
    )
    .expect("the removal toast");

    // Removing the project the page works in moves it to the next one, kept by the server.
    page.eval(&format!(
        "(() => {{ const head = ({two})?.querySelector('.proj-head'); \
if (!head) return false; \
head.dispatchEvent(new MouseEvent('contextmenu', {{bubbles: true, cancelable: true, view: window}})); \
return true; }})()",
        two = two
    ))
    .expect("the current project's menu");
    page.wait_for("Boolean(document.querySelector('.pop button'))", WAIT)
        .expect("the current project menu");
    click_text(&mut page, ".pop button", "Remove from the sidebar");
    page.wait_for(
        "view.cwd === null && document.querySelector('.welcome .chip.where')?.textContent\
.includes('Conversation')",
        WAIT,
    )
    .expect("the removed current project falls back to the next place");

    // The sidebar's wide hide and its narrow overlay keep aria-hidden and inert in step.
    page.click("#hide-side").expect("hide the sidebar");
    page.wait_for(
        "document.getElementById('app').classList.contains('noside') \
&& document.getElementById('side').getAttribute('aria-hidden') === 'true' \
&& JSON.parse(localStorage.getItem('noside') || 'false') === true",
        WAIT,
    )
    .expect("the wide sidebar hides and remembers it");
    page.click("#menu").expect("show the sidebar");
    page.wait_for(
        "!document.getElementById('app').classList.contains('noside') \
&& document.getElementById('side').getAttribute('aria-hidden') === 'false'",
        WAIT,
    )
    .expect("the wide sidebar returns");
    page.call(
        "Emulation.setDeviceMetricsOverride",
        json!({"width": 700, "height": 860, "deviceScaleFactor": 1, "mobile": false}),
    )
    .expect("a narrow window");
    page.wait_for(
        "innerWidth <= 760 \
&& getComputedStyle(document.getElementById('menu')).display !== 'none' \
&& document.getElementById('menu').checkVisibility()",
        WAIT,
    )
    .expect("the narrow layout and its menu button");
    page.wait_for(
        "(() => { const menu = document.getElementById('menu'); \
const box = menu.getBoundingClientRect(); \
const at = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2); \
return Boolean(at && menu.contains(at)); })()",
        WAIT,
    )
    .expect("the menu button is on screen and not covered");
    page.click("#menu").expect("open the overlay sidebar");
    page.wait_for(
        "document.getElementById('app').classList.contains('nav') \
&& document.getElementById('side').getAttribute('aria-hidden') === 'false' \
&& document.querySelector('main').hasAttribute('inert')",
        WAIT,
    )
    .expect("the overlay sidebar covers the page");
    page.key("Escape", 0).expect("close the overlay");
    page.wait_for(
        "!document.getElementById('app').classList.contains('nav') \
&& document.getElementById('side').getAttribute('aria-hidden') === 'true' \
&& !document.querySelector('main').hasAttribute('inert')",
        WAIT,
    )
    .expect("Escape closes the overlay");
    page.call("Emulation.clearDeviceMetricsOverride", json!({}))
        .expect("the wide window again");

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
