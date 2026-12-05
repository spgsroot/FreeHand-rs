//! Offline checks for the native web data routes: a real loopback server under the same guard,
//! a temporary copy of the legacy profile, and no model API or provider traffic.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freehand::storage::{sessions, settings};
use freehand::web::{self, state_api};
use serde_json::{Value, json};

struct Served {
    profile: tempfile::TempDir,
    cwd: tempfile::TempDir,
    port: u16,
    token: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Served {
    fn with_fixture() -> Self {
        Served::with_profile(Some(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/legacy_profile/home"),
        ))
    }

    fn with_profile(source: Option<PathBuf>) -> Self {
        let profile = tempfile::tempdir().unwrap();
        if let Some(source) = source {
            copy_tree(&source, profile.path());
        }
        let cwd = tempfile::tempdir().unwrap();
        let server = web::make_server(cwd.path(), 0).unwrap();
        let port = server.port();
        let token = server.hub().token().to_owned();
        let routes = state_api::router_at(profile.path().to_path_buf());
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime
                .block_on(server.serve_with_shutdown(routes, async move {
                    let _ = stopped.await;
                }))
                .unwrap();
        });
        let served = Served {
            profile,
            cwd,
            port,
            token,
            stop: Some(stop),
            thread: Some(thread),
        };
        served.wait_until_listening();
        served
    }

    fn home(&self) -> &Path {
        self.profile.path()
    }

    fn project(&self) -> PathBuf {
        fs::canonicalize(self.cwd.path()).unwrap()
    }

    fn wait_until_listening(&self) {
        let address: SocketAddr = format!("127.0.0.1:{}", self.port).parse().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if TcpStream::connect_timeout(&address, Duration::from_millis(50)).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the test server did not start listening");
    }

    fn ask(&self, path: &str) -> Answer {
        self.request("GET", path, None)
    }

    fn request(&self, method: &str, path: &str, body: Option<&str>) -> Answer {
        self.request_with_token(method, path, body, Some(&self.token))
    }

    fn request_with_token(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        token: Option<&str>,
    ) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut request = Vec::new();
        write!(
            request,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n",
            self.port
        )
        .unwrap();
        if let Some(token) = token {
            write!(request, "Authorization: Bearer {token}\r\n").unwrap();
        }
        write!(request, "Connection: close\r\n").unwrap();
        if let Some(body) = body {
            write!(
                request,
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        } else {
            request.extend_from_slice(b"\r\n");
        }
        stream.write_all(&request).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        parse(&raw)
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Answer {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    fn expect_security_headers(&self) {
        assert_eq!(self.header("cache-control"), Some("no-store"));
        assert_eq!(self.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(self.header("referrer-policy"), Some("no-referrer"));
        let length = self.body.len().to_string();
        assert_eq!(self.header("content-length"), Some(length.as_str()));
    }
}

fn parse(raw: &[u8]) -> Answer {
    let end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response headers")
        + 4;
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    Answer {
        status,
        headers,
        body: raw[end..].to_vec(),
    }
}

fn copy_tree(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let destination = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &destination);
        } else {
            fs::copy(entry.path(), destination).unwrap();
        }
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("{value}\n")).unwrap();
}

fn quote(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn add_session(
    home: &Path,
    id: &str,
    cwd: &Path,
    project: Option<&Path>,
    title: &str,
    asked: f64,
    extra: Value,
) {
    let dir = home.join("sessions").join(id);
    fs::create_dir_all(&dir).unwrap();
    let project = match project {
        Some(project) => Value::String(project.to_string_lossy().into_owned()),
        None => Value::Null,
    };
    let mut record = json!({
        "id": id,
        "cwd": cwd.to_string_lossy(),
        "project": project,
        "interactive": true,
        "title": title,
    });
    if let Value::Object(extra) = extra {
        for (key, value) in extra {
            record[key] = value;
        }
    }
    write_json(&dir.join("session.json"), &record);
    write_json(&dir.join("messages.json"), &json!([{"time": asked}]));
}

/// The fixture's model stays; the settings that the server answers from are made deterministic:
/// a saved key in a variable no real environment sets, the page's values, MCP servers, and a
/// personal skill and instructions file.
fn prepare_fixture(served: &Served) {
    let home = served.home();
    let mut config = read_json(&home.join("config.json"));
    config["web_theme"] = json!("light");
    config["show_thinking"] = json!("titles");
    config["notify"] = json!("bell");
    config["api_key_env"] = json!("FREEHAND_STATE_API_TEST_KEY");
    config["mcp_servers"] = json!({
        "files": {"command": "python3", "args": ["server.py"]},
        "docs": {"url": "https://mcp.example/mcp"},
    });
    write_json(&home.join("config.json"), &config);

    let mut auth = read_json(&home.join("auth.json"));
    auth["api_keys"]["FREEHAND_STATE_API_TEST_KEY"] = json!("sk-state-test-not-a-real-key");
    write_json(&home.join("auth.json"), &auth);

    fs::write(home.join("AGENTS.md"), "Personal instructions.\n").unwrap();
    let skill = home.join("skills").join("personal").join("SKILL.md");
    fs::create_dir_all(skill.parent().unwrap()).unwrap();
    fs::write(
        &skill,
        "---\nname: personal\ndescription: A personal skill\n---\nBody\n",
    )
    .unwrap();
}

fn post(served: &Served, path: &str, body: Value) -> Answer {
    served.request("POST", path, Some(&body.to_string()))
}

fn settings_doc(served: &Served) -> Value {
    read_json(&served.home().join("config.json"))
}

fn auth_doc(served: &Served) -> Value {
    read_json(&served.home().join("auth.json"))
}

struct FakeModels {
    url: String,
    captured: Arc<Mutex<String>>,
    thread: Option<JoinHandle<()>>,
}

impl FakeModels {
    fn start(status: u16, body: Value) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let captured = Arc::new(Mutex::new(String::new()));
        let seen = Arc::clone(&captured);
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut raw = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !raw.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).unwrap();
                assert!(read > 0, "request ended before its headers");
                raw.extend_from_slice(&chunk[..read]);
            }
            *seen.lock().unwrap() = String::from_utf8_lossy(&raw).into_owned();
            let body = body.to_string();
            write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        Self {
            url,
            captured,
            thread: Some(thread),
        }
    }

    fn header(&self, name: &str) -> Option<String> {
        self.captured.lock().unwrap().lines().find_map(|line| {
            line.split_once(':')
                .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.trim().to_owned())
        })
    }

    fn finish(&mut self) {
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

static COPILOT_ENV_LOCK: Mutex<()> = Mutex::new(());

struct CopilotFixture {
    _dir: tempfile::TempDir,
    runtime: PathBuf,
    scenario: String,
    capture: PathBuf,
}

fn copilot_fixture(scenario: &str) -> CopilotFixture {
    let dir = tempfile::tempdir().unwrap();
    CopilotFixture {
        capture: dir.path().join("capture.jsonl"),
        runtime: PathBuf::from(env!("CARGO_BIN_EXE_copilot-runtime-fixture")),
        scenario: scenario.to_owned(),
        _dir: dir,
    }
}

struct CopilotEnv {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl CopilotEnv {
    fn install(fixture: &CopilotFixture) -> Self {
        let lock = COPILOT_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut saved = Vec::new();
        for name in [
            "COPILOT_CLI_PATH",
            "FREEHAND_COPILOT_RUNTIME",
            "COPILOT_CLI_EXTRACT_DIR",
            "COPILOT_FIXTURE_SCENARIO",
            "COPILOT_FIXTURE_CAPTURE",
            "COPILOT_GITHUB_TOKEN",
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GITHUB_COPILOT_API_TOKEN",
            "COPILOT_PROVIDER_API_KEY",
            "COPILOT_PROVIDER",
            "COPILOT_API_URL",
            "COPILOT_HOME",
            "COPILOT_DISABLE_KEYTAR",
        ] {
            saved.push((name, std::env::var_os(name)));
            unsafe { std::env::remove_var(name) };
        }
        unsafe {
            std::env::set_var("COPILOT_CLI_PATH", &fixture.runtime);
            std::env::set_var("COPILOT_FIXTURE_SCENARIO", &fixture.scenario);
            std::env::set_var("COPILOT_FIXTURE_CAPTURE", &fixture.capture);
        }
        Self { saved, _lock: lock }
    }

    fn without_runtime() -> CopilotEnv {
        let lock = COPILOT_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut saved = Vec::new();
        for name in [
            "COPILOT_CLI_PATH",
            "FREEHAND_COPILOT_RUNTIME",
            "COPILOT_CLI_EXTRACT_DIR",
            "COPILOT_FIXTURE_SCENARIO",
            "COPILOT_FIXTURE_CAPTURE",
            "COPILOT_GITHUB_TOKEN",
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GITHUB_COPILOT_API_TOKEN",
            "COPILOT_PROVIDER_API_KEY",
            "COPILOT_PROVIDER",
            "COPILOT_API_URL",
            "COPILOT_HOME",
            "COPILOT_DISABLE_KEYTAR",
        ] {
            saved.push((name, std::env::var_os(name)));
            unsafe { std::env::remove_var(name) };
        }
        Self { saved, _lock: lock }
    }
}

impl Drop for CopilotEnv {
    fn drop(&mut self) {
        for (name, value) in &self.saved {
            match value {
                Some(value) => unsafe { std::env::set_var(name, value) },
                None => unsafe { std::env::remove_var(name) },
            }
        }
    }
}

fn wait_for_signin(served: &Served, done: bool) -> Value {
    for _ in 0..250 {
        let settings = served.ask("/api/settings").json();
        let signin = &settings["signin"];
        if done && signin["done"] == json!(true) {
            return settings;
        }
        if !done && signin["error"].is_string() {
            return settings;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the Copilot fixture sign-in did not settle");
}

fn captured_methods(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|entry| entry["method"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn state_lists_projects_pinned_and_no_project_sessions_with_the_stored_preferences() {
    let served = Served::with_fixture();
    prepare_fixture(&served);
    let home = served.home();
    let cwd = served.project();
    fs::create_dir_all(served.profile.path().join("beta")).unwrap();
    let beta = fs::canonicalize(served.profile.path().join("beta")).unwrap();
    add_session(
        home,
        "a1",
        &cwd,
        Some(&cwd),
        "Alpha pinned",
        300.0,
        json!({"pinned": true}),
    );
    add_session(
        home,
        "a2",
        &cwd,
        Some(&cwd),
        "Alpha newest",
        400.0,
        json!({}),
    );
    add_session(
        home,
        "a3",
        &cwd,
        Some(&cwd),
        "Alpha archived",
        100.0,
        json!({"archived": true}),
    );
    add_session(
        home,
        "b1",
        &beta,
        Some(&beta),
        "Beta newest",
        500.0,
        json!({"worktree": {"branch": "feat/state", "base": "main"}}),
    );
    let workspace = home.join("workspaces").join("n1");
    fs::create_dir_all(&workspace).unwrap();
    add_session(home, "n1", &workspace, None, "Loose live", 200.0, json!({}));
    add_session(
        home,
        "n2",
        &workspace,
        None,
        "Loose archived",
        50.0,
        json!({"archived": true}),
    );

    let answer = served.ask("/api/state");
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.header("content-type"),
        Some("application/json; charset=utf-8")
    );
    answer.expect_security_headers();
    let state = answer.json();
    assert_eq!(state["cwd"], json!(cwd.to_string_lossy()));
    assert_eq!(
        state["home"],
        json!(std::env::home_dir().unwrap().to_string_lossy())
    );
    assert_eq!(state["version"], json!(freehand::web::VERSION));
    assert_eq!(state["message_modes"], json!(["steer", "queue"]));
    assert_eq!(
        state["efforts"],
        json!(["low", "medium", "high", "xhigh", "max"])
    );
    assert_eq!(state["model"], json!("fixture-model"));
    assert_eq!(state["reasoning_effort"], json!("high"));
    let scope = state["models_scope"].as_str().unwrap();
    assert_eq!(scope.len(), 64);
    assert!(scope.chars().all(|ch| ch.is_ascii_hexdigit()));
    assert_eq!(state["theme"], json!("light"));
    assert_eq!(state["show_thinking"], json!("titles"));
    assert!(state["ready"].as_bool().unwrap());
    assert_eq!(state["project"], json!(cwd.to_string_lossy()));
    assert_eq!(state["trust"], Value::Null);
    assert_eq!(state["git"], json!(false));

    let ids = |value: &Value| -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(ids(&state["sessions"]), ["a1", "a2"]);
    assert_eq!(state["projects_total"], json!(2));
    assert_eq!(state["projects"][0]["path"], json!(beta.to_string_lossy()));
    assert_eq!(
        state["projects"][0]["sessions"][0]["branch"],
        json!("feat/state")
    );
    assert_eq!(state["projects"][1]["path"], json!(cwd.to_string_lossy()));
    assert_eq!(state["projects"][1]["count"], json!(2));
    assert_eq!(state["projects"][1]["archived"], json!(1));
    assert_eq!(ids(&state["pinned"]), ["a1"]);
    assert_eq!(state["no_project"]["count"], json!(1));
    assert_eq!(state["no_project"]["archived"], json!(1));
    assert_eq!(ids(&state["no_project"]["sessions"]), ["n1"]);
    let row = &state["projects"][1]["sessions"][0];
    assert_eq!(
        row["project"],
        json!(cwd.file_name().unwrap().to_string_lossy())
    );
    assert_eq!(row["calls"], json!(0));
    assert_eq!(row["busy"], json!(false));

    let all = served.ask("/api/state?all_no_project=1").json();
    assert_eq!(ids(&all["no_project"]["sessions"]), ["n1"]);
    let one = served.ask("/api/state?projects=1").json();
    assert_eq!(one["projects_total"], json!(2));
    assert_eq!(one["projects"].as_array().unwrap().len(), 1);
    let no_project = served.ask("/api/state?no_project=1").json();
    assert_eq!(no_project["cwd"], Value::Null);
    assert_eq!(no_project["project"], Value::Null);
    assert_eq!(no_project["trust"], Value::Null);
    assert_eq!(no_project["git"], json!(false));
    assert_eq!(ids(&no_project["sessions"]), ["n1"]);

    let missing = served.ask("/api/state?cwd=%2Fno%2Fsuch%2Ffolder");
    assert_eq!(missing.status, 400);
    assert_eq!(
        missing.json()["error"],
        json!("/no/such/folder does not exist.")
    );
    let file = served.home().join("config.json");
    let not_folder = served.ask(&format!("/api/state?cwd={}", quote(file.to_str().unwrap())));
    assert_eq!(not_folder.status, 400);
    assert!(
        not_folder.json()["error"]
            .as_str()
            .unwrap()
            .contains("is not a folder.")
    );

    settings::set(served.home(), "api_base", json!("http://127.0.0.1:9999/v1")).unwrap();
    let changed = served.ask("/api/state").json();
    assert_ne!(changed["models_scope"], json!(scope));
    assert_eq!(changed["model"], json!("fixture-model"));

    settings::update(served.home(), |settings| {
        settings.insert(
            "web_projects".to_owned(),
            json!({"hidden": [beta.to_string_lossy()]}),
        );
        Ok(())
    })
    .unwrap();
    let hidden = served.ask("/api/state").json();
    assert_eq!(ids(&hidden["sessions"]), ["a1", "a2"]);
    assert_eq!(hidden["projects_total"], json!(1));
    assert_eq!(hidden["projects"][0]["path"], json!(cwd.to_string_lossy()));
}

#[test]
fn archived_route_filters_by_project_and_lists_the_sidebar_row() {
    let served = Served::with_fixture();
    prepare_fixture(&served);
    let home = served.home();
    let cwd = served.project();
    let beta = served.profile.path().join("beta");
    fs::create_dir_all(&beta).unwrap();
    add_session(home, "live", &cwd, Some(&cwd), "Live", 200.0, json!({}));
    add_session(
        home,
        "old",
        &cwd,
        Some(&cwd),
        "Old",
        100.0,
        json!({"archived": true}),
    );
    add_session(
        home,
        "elsewhere",
        &beta,
        Some(&beta),
        "Elsewhere",
        150.0,
        json!({"archived": true}),
    );
    let workspace = home.join("workspaces").join("loose");
    fs::create_dir_all(&workspace).unwrap();
    add_session(
        home,
        "loose",
        &workspace,
        None,
        "Loose",
        120.0,
        json!({"archived": true}),
    );

    let answer = served.ask(&format!(
        "/api/archived?path={}",
        quote(cwd.to_str().unwrap())
    ));
    assert_eq!(answer.status, 200);
    answer.expect_security_headers();
    let hits = answer.json()["hits"].clone();
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["id"], json!("old"));
    assert_eq!(hits[0]["archived"], json!(true));
    assert_eq!(hits[0]["title"], json!("Old"));
    assert_eq!(
        hits[0]["project"],
        json!(cwd.file_name().unwrap().to_string_lossy())
    );

    let loose = served.ask("/api/archived?no_project=1").json();
    assert_eq!(loose["hits"][0]["id"], json!("loose"));
    let none = served.ask("/api/archived").json();
    assert_eq!(none["hits"], json!([]));
}

#[test]
fn settings_route_reports_stored_metadata_and_never_a_credential() {
    let served = Served::with_fixture();
    prepare_fixture(&served);
    let home = served.home();

    let answer = served.ask("/api/settings");
    assert_eq!(answer.status, 200);
    answer.expect_security_headers();
    let shown = answer.json();
    let raw = answer.text();
    assert!(!raw.contains("sk-fixture-not-a-real-key"));
    assert!(!raw.contains("sk-state-test-not-a-real-key"));

    let chatgpt = &shown["credentials"][0];
    assert_eq!(chatgpt["id"], json!("chatgpt"));
    assert_eq!(chatgpt["present"], json!(true));
    assert_eq!(chatgpt["source"], json!("sign-in"));
    assert_eq!(chatgpt["detail"], json!("fixture@example.invalid"));
    assert_eq!(chatgpt["name"], json!("ChatGPT"));
    assert_eq!(shown["credentials"][1]["id"], json!("copilot"));
    assert_eq!(shown["credentials"][1]["present"], json!(false));
    let openai = shown["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("openai"))
        .unwrap();
    assert_eq!(openai["present"], json!(true));
    assert_eq!(openai["detail"], json!("OPENAI_API_KEY"));

    assert_eq!(shown["provider"], json!("openai-responses"));
    assert_eq!(shown["model"], json!("fixture-model"));
    assert_eq!(shown["current"], Value::Null);
    assert_eq!(shown["gateway"], json!(false));
    assert_eq!(shown["api_base"], json!("http://127.0.0.1:18080"));
    assert_eq!(shown["connection_name"], json!("Current connection"));
    assert_eq!(
        shown["connection_credential"],
        json!({
            "source": "saved",
            "variable": "FREEHAND_STATE_API_TEST_KEY",
            "ready": true,
            "saved": true,
        })
    );
    assert_eq!(shown["values"]["web_theme"], json!("light"));
    assert_eq!(shown["values"]["show_thinking"], json!("titles"));
    assert_eq!(shown["values"]["notify"], json!("bell"));
    assert_eq!(shown["values"]["progress_updates"], Value::Null);
    assert_eq!(shown["values"]["next_question"], Value::Null);
    assert_eq!(
        shown["mcp"],
        json!([
            {"name": "files", "target": "python3 server.py", "kind": "command"},
            {"name": "docs", "target": "https://mcp.example/mcp", "kind": "url"},
        ])
    );
    assert_eq!(
        shown["skills"],
        json!([{
            "name": "personal",
            "description": "A personal skill",
            "path": home.join("skills/personal/SKILL.md").to_string_lossy(),
        }])
    );
    assert_eq!(
        shown["instructions"],
        json!(home.join("AGENTS.md").to_string_lossy())
    );
    assert_eq!(shown["home"], json!(home.to_string_lossy()));
    assert_eq!(shown["version"], json!(freehand::web::VERSION));
    assert_eq!(
        shown["paths"],
        json!({
            "config": home.join("config.json").to_string_lossy(),
            "sessions": home.join("sessions").to_string_lossy(),
        })
    );
    assert_eq!(
        shown["signin"],
        json!({"url": null, "error": null, "done": null, "code": null, "service": null})
    );

    let missing = served.ask("/api/settings?cwd=%2Fno%2Fsuch%2Ffolder");
    assert_eq!(missing.status, 400);
    assert_eq!(missing.json()["code"], json!("error"));
}

#[test]
fn skills_follow_project_trust_and_a_project_skill_replaces_a_personal_one() {
    let served = Served::with_fixture();
    prepare_fixture(&served);
    let home = served.home();
    let cwd = served.project();
    let project_skill = cwd.join(".freehand/skills/personal/SKILL.md");
    fs::create_dir_all(project_skill.parent().unwrap()).unwrap();
    fs::write(
        &project_skill,
        "---\nname: personal\ndescription:   Project\n  personal skill\n---\nBody\n",
    )
    .unwrap();
    let only = cwd.join(".agents/skills/projectonly/SKILL.md");
    fs::create_dir_all(only.parent().unwrap()).unwrap();
    fs::write(
        &only,
        "---\nname: projectonly\ndescription: Only here\n---\nBody\n",
    )
    .unwrap();

    let before = served.ask(&format!(
        "/api/settings?cwd={}",
        quote(cwd.to_str().unwrap())
    ));
    let before = before.json();
    assert_eq!(before["skills"].as_array().unwrap().len(), 1);
    assert_eq!(
        before["skills"][0]["description"],
        json!("A personal skill")
    );

    let mut config = read_json(&home.join("config.json"));
    let projects = config["projects"].as_object_mut().unwrap();
    projects.insert(cwd.to_string_lossy().into_owned(), json!("trusted"));
    write_json(&home.join("config.json"), &config);
    let trusted = served
        .ask(&format!(
            "/api/settings?cwd={}",
            quote(cwd.to_str().unwrap())
        ))
        .json();
    let skills = trusted["skills"].as_array().unwrap();
    assert_eq!(skills[0]["name"], json!("personal"));
    assert_eq!(skills[0]["description"], json!("Project personal skill"));
    assert_eq!(skills[0]["path"], json!(project_skill.to_string_lossy()));
    assert_eq!(skills[1]["name"], json!("projectonly"));
    assert_eq!(skills[1]["description"], json!("Only here"));
}

#[test]
fn saved_workbench_drafts_sync_in_revision_order_and_bootstrap_safely() {
    let served = Served::with_fixture();
    let path = "/api/workbench/state";
    let post = |body: Value| served.request("POST", path, Some(&body.to_string()));
    let saved = post(
        json!({"changes": {"freehand.stateApi": "<tag> & 漢字 😀"}, "client": "browser", "seq": 2}),
    );
    assert_eq!(saved.status, 200);
    assert_eq!(saved.json(), json!({"ok": true}));
    let stale =
        post(json!({"changes": {"freehand.stateApi": "obsolete"}, "client": "browser", "seq": 1}));
    assert_eq!(stale.status, 200);
    let bad_revision = post(
        json!({"changes": {"freehand.stateApi": "invalid"}, "client": "browser", "seq": true}),
    );
    assert_eq!(bad_revision.status, 400);
    assert_eq!(
        bad_revision.json(),
        json!({"error": "Invalid draft revision.", "code": "workbench"})
    );
    let bad_patch = post(json!({"changes": {"invalid": "ignored"}}));
    assert_eq!(bad_patch.status, 400);
    assert_eq!(
        bad_patch.json(),
        json!({"error": "Unknown UI state key.", "code": "workbench"})
    );
    let malformed = served.request("POST", path, Some("["));
    assert_eq!(malformed.status, 400);

    let answer = served.ask("/api/workbench/state");
    assert_eq!(answer.status, 200);
    answer.expect_security_headers();
    let state = answer.json();
    assert_eq!(state["freehand.stateApi"], json!("<tag> & 漢字 😀"));
    assert_eq!(state["theme"], json!("dark"));
    assert_eq!(
        state["freehand.drafts"],
        json!("{\"20260101-000000-abc123\": \"draft two\"}")
    );

    let bootstrap = served.ask("/api/workbench/bootstrap.js");
    assert_eq!(bootstrap.status, 200);
    assert_eq!(
        bootstrap.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    bootstrap.expect_security_headers();
    let body = bootstrap.text();
    assert!(body.starts_with("window.freehandSavedState="));
    assert!(body.ends_with(";"));
    assert!(!body.contains("<tag>"));
    assert!(!body.contains('漢'));
    assert!(body.contains("\\u003c"));
    assert!(body.contains("\\u6f22"));
    assert!(body.contains("\\ud83d\\ude00"));
    let json_text = body
        .trim_start_matches("window.freehandSavedState=")
        .trim_end_matches(';');
    let parsed: Value = serde_json::from_str(json_text).unwrap();
    assert_eq!(parsed["freehand.stateApi"], json!("<tag> & 漢字 😀"));
}

#[test]
fn export_serves_markdown_and_html_with_clean_attachment_names() {
    let served = Served::with_fixture();
    prepare_fixture(&served);
    let id = "20260101-000000-abc123";

    let html = served.ask(&format!("/api/sessions/{id}/export"));
    assert_eq!(html.status, 200);
    assert_eq!(
        html.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(html.header("content-security-policy"), Some("sandbox"));
    assert_eq!(
        html.header("content-disposition"),
        Some(
            "attachment; filename=\"freehand-Create-the-fixture-note.html\"; \
             filename*=UTF-8''freehand-Create-the-fixture-note.html"
        )
    );
    assert!(html.text().starts_with("<!doctype html>"));
    assert!(html.text().contains("Recorded the note."));

    let markdown = served.ask(&format!("/api/sessions/{id}/export?format=md"));
    assert_eq!(markdown.status, 200);
    assert_eq!(
        markdown.header("content-type"),
        Some("text/markdown; charset=utf-8")
    );
    assert_eq!(markdown.header("content-security-policy"), Some("sandbox"));
    assert!(markdown.text().contains("Recorded the note."));
    assert!(!markdown.text().contains("<context>"));

    sessions::set_title(&served.home().join("sessions").join(id), "购物车 修复").unwrap();
    let wide = served.ask(&format!("/api/sessions/{id}/export?format=md"));
    assert_eq!(
        wide.header("content-disposition"),
        Some(
            "attachment; filename=\"freehand-20260101-000000-abc123.md\"; \
             filename*=UTF-8''freehand-%E8%B4%AD%E7%89%A9%E8%BD%A6-%E4%BF%AE%E5%A4%8D.md"
        )
    );

    let missing = served.ask("/api/sessions/nothing-here/export");
    assert_eq!(missing.status, 404);
    assert_eq!(
        missing.json(),
        json!({"error": "No such session.", "code": "error"})
    );
}

#[test]
fn page_settings_mutate_only_the_five_allowed_keys_and_return_the_panel() {
    let served = Served::with_fixture();
    let before = fs::read(served.home().join("config.json")).unwrap();

    let refused = served.request_with_token(
        "POST",
        "/api/settings",
        Some(&json!({"key": "web_theme", "value": "light"}).to_string()),
        None,
    );
    assert_eq!(refused.status, 403);
    assert_eq!(fs::read(served.home().join("config.json")).unwrap(), before);

    let light = post(
        &served,
        "/api/settings",
        json!({"key": "web_theme", "value": "light"}),
    );
    assert_eq!(light.status, 200);
    light.expect_security_headers();
    assert_eq!(light.json()["values"]["web_theme"], json!("light"));
    assert_eq!(settings_doc(&served)["web_theme"], json!("light"));
    assert_eq!(served.ask("/api/state").json()["theme"], json!("light"));

    let removed = post(
        &served,
        "/api/settings",
        json!({"key": "web_theme", "value": null}),
    );
    assert_eq!(removed.status, 200);
    assert_eq!(removed.json()["values"]["web_theme"], Value::Null);
    assert!(settings_doc(&served).get("web_theme").is_none());

    assert_eq!(
        post(
            &served,
            "/api/settings",
            json!({"key": "show_thinking", "value": "titles"})
        )
        .status,
        200
    );
    assert_eq!(
        post(
            &served,
            "/api/settings",
            json!({"key": "progress_updates", "value": false})
        )
        .status,
        200
    );
    assert_eq!(
        post(
            &served,
            "/api/settings",
            json!({"key": "progress_updates", "value": "false"})
        )
        .status,
        400
    );
    assert_eq!(
        post(
            &served,
            "/api/settings",
            json!({"key": "progress_updates", "value": 1})
        )
        .status,
        400
    );

    for body in [
        json!({"key": "model", "value": "x"}),
        json!({"key": "api_base", "value": "http://elsewhere.example"}),
        json!({"key": "sandbox", "value": "danger-full-access"}),
        json!({"key": "web_theme", "value": "blue"}),
        json!({"value": "light"}),
    ] {
        let refused = post(&served, "/api/settings", body);
        assert_eq!(refused.status, 400);
        assert_eq!(refused.json()["code"], json!("error"));
    }
    assert!(
        post(
            &served,
            "/api/settings",
            json!({"key": "notify", "value": "system"})
        )
        .status
            == 200
    );
    let panel = served.ask("/api/settings");
    let raw = panel.text();
    assert!(!raw.contains("fixture-refresh-token-not-a-real-credential"));
    assert!(!raw.contains("sk-fixture-not-a-real-key"));
}

#[test]
fn advanced_settings_persist_into_the_active_profile_and_reject_bad_values_atomically() {
    let served = Served::with_fixture();
    let shown = served.ask("/api/workbench/advanced");
    assert_eq!(shown.status, 200);
    shown.expect_security_headers();
    let shown = shown.json();
    assert_eq!(
        shown["defaults"]["models"]["openai-responses"],
        json!("gpt-6.1-sol")
    );
    assert_eq!(shown["defaults"]["models"]["openai-chat"], Value::Null);
    assert_eq!(shown["defaults"]["reasoning_effort"], json!("high"));
    assert_eq!(
        shown["providers"],
        json!(["openai-responses", "openai-chat", "anthropic", "copilot"])
    );
    assert_eq!(shown["values"]["api_base"], json!("http://127.0.0.1:18080"));
    assert!(!shown.to_string().contains("sk-fixture-not-a-real-key"));

    let saved = post(
        &served,
        "/api/workbench/advanced",
        json!({"values": {
            "model": "advanced-model",
            "reasoning_effort": "low",
            "bash_timeout_s": 43,
            "shell_environment_policy": {"inherit": "none"},
            "compaction": {"enabled": true, "reserve_tokens": 1000},
        }}),
    );
    assert_eq!(saved.status, 200);
    assert_eq!(saved.json(), json!({"ok": true}));
    let settings = settings_doc(&served);
    assert_eq!(settings["model"], json!("advanced-model"));
    assert_eq!(settings["reasoning_effort"], json!("low"));
    assert_eq!(settings["bash_timeout_s"], json!(43));
    assert_eq!(
        settings["connections"]["fixture-connection"]["config"]["model"],
        json!("advanced-model")
    );
    assert_eq!(
        served.ask("/api/workbench/advanced").json()["values"]["compaction"]["reserve_tokens"],
        json!(1000)
    );

    assert_eq!(
        post(
            &served,
            "/api/workbench/advanced",
            json!({"values": {"model": null}})
        )
        .status,
        200
    );
    assert!(settings_doc(&served).get("model").is_none());

    let invalid = [
        json!({"sandbox": "danger-full-access"}),
        json!({"auth": "invalid"}),
        json!({"auth": true}),
        json!({"api_key_env": "not a variable"}),
        json!({"api_key_env": 42}),
        json!({"provider": "typo"}),
        json!({"api_base": "http://remote.example/v1"}),
        json!({"api_base": "https://user:password@example.invalid/v1"}),
        json!({"api_base": "https://example.invalid/v1?q=1"}),
        json!({"context_window": true}),
        json!({"context_window": 0}),
        json!({"max_output_tokens": 0}),
        json!({"request_max_retries": -1}),
        json!({"stream_max_retries": 101}),
        json!({"request_max_retries": true}),
        json!({"stream_idle_timeout_ms": 0}),
        json!({"unbounded_connection_retries": "false"}),
        json!({"request_extra": []}),
        json!({"gateway": {"api_key_env": "GW_KEY"}}),
        json!({"gateway": {"api_base": "https://gateway.example/v1", "accounts": {"x": 1}}}),
        json!({"gateway": {"api_base": "https://gateway.example/v1", "api_key_env": "bad name"}}),
        json!({"gateway": {"api_base": "https://gateway.example/v1",
                            "anthropic_api_base": "https://user:password@example.invalid"}}),
        json!({"model_options": {"m": {"context_window": -1}}}),
        json!({"model_options": {"m": {"headers": {"authorization": "secret"}}}}),
        json!({"bash_timeout_s": 0}),
        json!({"service_tier": "two words"}),
        json!({"compaction": {"enabled": true, "threshold_tokens": 0}}),
    ];
    for values in invalid {
        let before = settings_doc(&served);
        let refused = post(
            &served,
            "/api/workbench/advanced",
            json!({"values": values}),
        );
        assert_eq!(refused.status, 400, "{}", refused.text());
        assert_eq!(settings_doc(&served), before, "{}", refused.text());
    }
}

#[test]
fn connection_profiles_persist_keys_without_echoing_them_and_can_be_activated() {
    let served = Served::with_fixture();
    let listed = served.ask("/api/workbench/connections");
    assert_eq!(listed.status, 200);
    listed.expect_security_headers();
    let listed = listed.json();
    assert_eq!(listed["active"], json!("fixture-connection"));
    let ids: Vec<&str> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["current", "fixture-connection"]);
    assert_eq!(listed["presets"].as_array().unwrap().len(), 21);
    assert_eq!(listed["presets"][0]["id"], json!("custom"));
    assert_eq!(listed["presets"][5]["id"], json!("openai"));
    assert!(
        listed["presets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == json!("deepseek"))
    );

    let added = post(
        &served,
        "/api/workbench/connection",
        json!({
            "name": "Work",
            "config": {"provider": "openai-chat", "api_base": "http://localhost:9999/v1",
                       "model": "work-model", "auth": "api_key"},
            "key": "sk-work-fixture-key",
        }),
    );
    assert_eq!(added.status, 200, "{}", added.text());
    let added = added.json();
    let cid = added["id"].as_str().unwrap().to_owned();
    assert_eq!(cid.len(), 12);
    assert_eq!(added["check_required"], json!(true));
    assert!(!added.to_string().contains("sk-work-fixture-key"));
    let environment = format!("FREEHAND_CONNECTION_{}_API_KEY", cid.to_uppercase());
    let settings = settings_doc(&served);
    let config = &settings["connections"][&cid]["config"];
    assert_eq!(config["api_key_env"], json!(environment));
    assert_eq!(settings["connections"][&cid]["name"], json!("Work"));
    assert_eq!(
        auth_doc(&served)["api_keys"][&environment],
        json!("sk-work-fixture-key")
    );
    assert!(!settings.to_string().contains("sk-work-fixture-key"));
    let overview = served.ask("/api/workbench/connections");
    assert!(!overview.text().contains("sk-work-fixture-key"));

    let row = served.ask("/api/workbench/connections").json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == json!(cid))
        .cloned()
        .unwrap();
    assert_eq!(row["credential"]["source"], json!("saved"));
    assert_eq!(row["credential"]["saved"], json!(true));
    assert_eq!(row["default_model"], Value::Null);

    let activated = post(
        &served,
        "/api/workbench/connection",
        json!({
            "operation": "activate", "id": cid,
        }),
    );
    assert_eq!(activated.status, 200);
    let settings = settings_doc(&served);
    assert_eq!(settings["active_connection"], json!(cid));
    assert_eq!(settings["provider"], json!("openai-chat"));
    assert_eq!(settings["model"], json!("work-model"));
    assert_eq!(settings["api_base"], json!("http://localhost:9999/v1"));
    let panel = served.ask("/api/settings").json();
    assert_eq!(panel["provider"], json!("openai-chat"));
    assert_eq!(panel["model"], json!("work-model"));
    assert_eq!(panel["connection_name"], json!("Work"));
    assert_eq!(panel["connection_credential"]["source"], json!("saved"));
    assert_eq!(
        panel["connection_credential"]["variable"],
        json!(environment)
    );
    let state = served.ask("/api/state").json();
    assert_eq!(state["model"], json!("work-model"));
    assert_eq!(state["ready"], json!(true));

    let before = settings_doc(&served);
    let invalid = post(
        &served,
        "/api/workbench/connection",
        json!({
            "name": "Broken",
            "config": {"provider": "openai-chat", "api_base": "http://remote.example/v1",
                       "model": "broken"},
            "key": "sk-broken-fixture-key",
        }),
    );
    assert_eq!(invalid.status, 400);
    assert_eq!(settings_doc(&served), before);
    assert!(
        !auth_doc(&served)
            .to_string()
            .contains("sk-broken-fixture-key")
    );

    let no_model = post(
        &served,
        "/api/workbench/connection",
        json!({
            "name": "No model", "default": true,
            "config": {"provider": "openai-chat", "api_base": "http://localhost:9999/v1",
                       "auth": "api_key"},
        }),
    );
    assert_eq!(no_model.status, 400);
    assert_eq!(no_model.json()["code"], json!("workbench"));

    assert_eq!(
        post(
            &served,
            "/api/workbench/connection",
            json!({"operation": "activate", "id": "missing"})
        )
        .status,
        404
    );
    assert_eq!(
        post(
            &served,
            "/api/workbench/connection",
            json!({"operation": "delete", "id": cid, "confirm": true})
        )
        .status,
        409
    );
    assert_eq!(
        post(
            &served,
            "/api/workbench/connection",
            json!({"operation": "delete", "id": "fixture-connection"})
        )
        .status,
        400
    );
    assert_eq!(
        post(
            &served,
            "/api/workbench/connection",
            json!({"operation": "delete", "id": "fixture-connection", "confirm": true})
        )
        .status,
        200
    );
    assert!(
        settings_doc(&served)["connections"]
            .get("fixture-connection")
            .is_none()
    );

    let keyed = post(
        &served,
        "/api/workbench/endpoint-key",
        json!({"name": "CUSTOM_ENDPOINT_TEST_KEY", "key": "sk-endpoint-fixture"}),
    );
    assert_eq!(keyed.status, 200);
    assert_eq!(
        auth_doc(&served)["api_keys"]["CUSTOM_ENDPOINT_TEST_KEY"],
        json!("sk-endpoint-fixture")
    );
    assert!(
        !served
            .ask("/api/settings")
            .text()
            .contains("sk-endpoint-fixture")
    );
    let removed = post(
        &served,
        "/api/workbench/endpoint-key",
        json!({"name": "CUSTOM_ENDPOINT_TEST_KEY", "key": null}),
    );
    assert_eq!(removed.status, 200);
    assert!(
        auth_doc(&served)["api_keys"]
            .get("CUSTOM_ENDPOINT_TEST_KEY")
            .is_none()
    );
    assert_eq!(
        post(
            &served,
            "/api/workbench/endpoint-key",
            json!({"name": "bad name", "key": "x"})
        )
        .status,
        400
    );
}

#[test]
fn health_reports_the_profile_and_repairs_an_invalid_config_with_a_backup() {
    let served = Served::with_fixture();
    let health = served.ask("/api/workbench/health");
    assert_eq!(health.status, 200);
    health.expect_security_headers();
    let health = health.json();
    assert_eq!(health["version"], json!(freehand::web::VERSION));
    assert_eq!(health["pid"], json!(std::process::id()));
    assert!(health["started"].as_f64().unwrap() > 0.0);
    assert_eq!(health["busy"], json!(false));
    assert_eq!(health["build"], json!(""));
    assert_eq!(health["home"], json!(served.home().to_string_lossy()));
    assert!(health["git"].is_boolean());
    assert!(health["disk_free"].as_u64().unwrap() > 0);
    assert!(health["ui_bytes"].as_u64().unwrap() > 0);
    assert_eq!(health["terminals"], json!(0));
    assert_eq!(health["config_ok"], json!(true));
    assert_eq!(health["config_error"], Value::Null);

    fs::write(served.home().join("config.json"), "{broken").unwrap();
    let broken = served.ask("/api/workbench/health").json();
    assert_eq!(broken["config_ok"], json!(false));
    assert!(
        broken["config_error"]
            .as_str()
            .unwrap()
            .contains("config.json")
    );
    assert_eq!(
        post(&served, "/api/workbench/repair-config", json!({})).status,
        400
    );
    let repaired = post(
        &served,
        "/api/workbench/repair-config",
        json!({"confirm": true}),
    );
    assert_eq!(repaired.status, 200);
    let backup = PathBuf::from(repaired.json()["backup"].as_str().unwrap());
    assert_eq!(fs::read_to_string(backup).unwrap(), "{broken");
    assert_eq!(settings_doc(&served), json!({}));
    assert_eq!(
        served.ask("/api/workbench/health").json()["config_ok"],
        json!(true)
    );
}

#[test]
fn model_metadata_returns_only_public_capability_fields() {
    let served = Served::with_fixture();
    write_json(
        &served.home().join("models.json"),
        &json!({"models": {
            "fixture-model": {
                "context_window": 32000,
                "max_output_tokens": 1000,
                "input_modalities": ["text", "image", "text"],
                "reasoning": true,
                "pricing": {"input": 0.1},
                "api_key": "sk-cache-secret",
            }
        }}),
    );
    let answer = served.ask("/api/workbench/model-metadata?model=fixture-model");
    assert_eq!(answer.status, 200);
    answer.expect_security_headers();
    assert_eq!(
        answer.json(),
        json!({
            "model": "fixture-model",
            "metadata": {
                "context_window": 32000,
                "max_output_tokens": 1000,
                "input_modalities": ["image", "text"],
                "reasoning": true,
            }
        })
    );
    assert!(!answer.text().contains("sk-cache-secret"));
    assert!(!answer.text().contains("pricing"));

    assert_eq!(
        served
            .ask("/api/workbench/model-metadata?model=unknown-model")
            .json()["metadata"],
        json!({})
    );
    let long = quote(&"x".repeat(501));
    let refused = served.ask(&format!("/api/workbench/model-metadata?model={long}"));
    assert_eq!(refused.status, 400);
    assert_eq!(refused.json()["code"], json!("workbench"));

    let bundled: Value = serde_json::from_slice(
        &fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/freehand/model-metadata.json"))
            .unwrap(),
    )
    .unwrap();
    let (model, expected) = bundled["models"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, info)| info["context_window"].is_i64())
        .unwrap();
    let answer = served.ask(&format!(
        "/api/workbench/model-metadata?model={}",
        quote(model)
    ));
    assert_eq!(answer.status, 200);
    let metadata = answer.json();
    assert_eq!(metadata["model"], json!(model));
    assert_eq!(
        metadata["metadata"]["context_window"],
        expected["context_window"]
    );
    for key in metadata["metadata"].as_object().unwrap().keys() {
        assert!(
            [
                "context_window",
                "max_output_tokens",
                "input_modalities",
                "reasoning"
            ]
            .contains(&key.as_str())
        );
    }
}

#[test]
fn projects_persist_the_sidebar_list_without_touching_sessions() {
    let served = Served::with_fixture();
    let folder = served.home().join("sidebar-project");
    fs::create_dir_all(&folder).unwrap();
    let folder = fs::canonicalize(&folder).unwrap();
    let added = post(
        &served,
        "/api/projects",
        json!({"path": folder.to_string_lossy()}),
    );
    assert_eq!(added.status, 200);
    assert_eq!(added.json()["path"], json!(folder.to_string_lossy()));
    let projects = &settings_doc(&served)["web_projects"];
    assert_eq!(projects["added"], json!([folder.to_string_lossy()]));
    assert_eq!(projects["hidden"], json!([]));

    assert_eq!(
        post(
            &served,
            "/api/projects",
            json!({"path": folder.to_string_lossy(), "remove": true})
        )
        .status,
        200
    );
    let projects = &settings_doc(&served)["web_projects"];
    assert_eq!(projects["added"], json!([]));
    assert_eq!(projects["hidden"], json!([folder.to_string_lossy()]));
    assert_eq!(
        post(&served, "/api/projects", json!({"path": "/no/such/folder"})).status,
        400
    );
    assert_eq!(
        post(&served, "/api/projects", json!({"remove": true})).status,
        400
    );
}

#[test]
fn saved_key_login_sets_the_first_provider_and_logout_removes_only_its_key() {
    let served = Served::with_profile(None);
    let signed = post(
        &served,
        "/api/login",
        json!({"service": "deepseek", "key": "sk-deepseek-fixture"}),
    );
    assert_eq!(signed.status, 200, "{}", signed.text());
    let signed_body = signed.json();
    assert_eq!(signed_body["provider"], json!("openai-chat"));
    assert_eq!(signed_body["model"], json!("deepseek-v4-pro"));
    assert_eq!(
        signed_body["api_base"],
        json!("https://api.deepseek.com/v1")
    );
    assert_eq!(
        auth_doc(&served)["api_keys"]["DEEPSEEK_API_KEY"],
        json!("sk-deepseek-fixture")
    );
    let settings = settings_doc(&served);
    assert_eq!(settings["provider"], json!("openai-chat"));
    assert_eq!(settings["model"], json!("deepseek-v4-pro"));
    assert_eq!(settings["active_connection"].as_str().unwrap().len(), 12);
    assert!(!settings.to_string().contains("sk-deepseek-fixture"));
    assert!(!signed.text().contains("sk-deepseek-fixture"));

    let second = post(
        &served,
        "/api/login",
        json!({"service": "openai", "key": "sk-openai-fixture"}),
    );
    assert_eq!(second.status, 200);
    assert_eq!(settings_doc(&served)["provider"], json!("openai-chat"));
    assert_eq!(
        auth_doc(&served)["api_keys"]["OPENAI_API_KEY"],
        json!("sk-openai-fixture")
    );

    let out = post(&served, "/api/logout", json!({"service": "deepseek"}));
    assert_eq!(out.status, 200);
    assert!(
        auth_doc(&served)["api_keys"]
            .get("DEEPSEEK_API_KEY")
            .is_none()
    );
    assert_eq!(
        auth_doc(&served)["api_keys"]["OPENAI_API_KEY"],
        json!("sk-openai-fixture")
    );
    assert_eq!(
        post(
            &served,
            "/api/login",
            json!({"service": "nope", "key": "sk-nope"})
        )
        .status,
        400
    );
    assert_eq!(
        post(&served, "/api/logout", json!({"service": "nope"})).status,
        400
    );
    assert_eq!(
        post(&served, "/api/provider", json!({"service": "anthropic"})).status,
        200
    );
    assert_eq!(settings_doc(&served)["provider"], json!("anthropic"));
}

#[test]
fn chatgpt_sign_in_is_reported_without_a_second_runtime() {
    let served = Served::with_profile(None);
    let initial = served.ask("/api/settings").json();
    assert_eq!(
        initial["signin"],
        json!({"url": null, "error": null, "done": null, "code": null, "service": null})
    );
    // Starting the sign-in only constructs the loopback callback URL; it makes no network request
    // until a browser reaches it. The background wait is left to the test process ending.
    let started = post(&served, "/api/login", json!({"service": "chatgpt"}));
    assert_eq!(started.status, 200);
    let signin = started.json()["signin"].clone();
    assert_eq!(signin["service"], Value::Null);
    if let Some(url) = signin["url"].as_str() {
        assert!(url.starts_with("https://auth.openai.com/api/accounts/authorize?"));
        assert!(url.contains("code_challenge="));
    } else {
        assert!(
            signin["error"]
                .as_str()
                .is_some_and(|error| !error.is_empty())
        );
    }
    let shown = served.ask("/api/settings").json()["signin"].clone();
    assert_eq!(shown["service"], Value::Null);
    assert_eq!(shown["url"], signin["url"]);
    assert!(!signin.to_string().contains("fixture-refresh-token"));

    assert_eq!(
        post(&served, "/api/logout", json!({"service": "chatgpt"})).status,
        200
    );
}

#[test]
fn connection_models_route_uses_the_selected_profile_and_never_leaks_a_chatgpt_token() {
    let served = Served::with_fixture();
    let mut fake = FakeModels::start(200, json!({"data": [{"id": "alpha"}, {"id": "beta"}]}));
    write_json(
        &served.home().join("models.json"),
        &json!({"models": {
            "alpha": {"context_window": 32000, "api_key": "cache-secret"}
        }}),
    );
    let added = post(
        &served,
        "/api/workbench/connection",
        json!({
            "name": "Local",
            "config": {"provider": "openai-chat", "api_base": fake.url, "auth": "none",
                       "model": "route-model"},
        }),
    );
    assert_eq!(added.status, 200, "{}", added.text());
    let cid = added.json()["id"].as_str().unwrap().to_owned();
    let listed = post(
        &served,
        "/api/workbench/connection-models",
        json!({"id": cid}),
    );
    assert_eq!(listed.status, 200, "{}", listed.text());
    let listed = listed.json();
    assert_eq!(listed["models"], json!(["alpha", "beta"]));
    assert_eq!(listed["current"], json!("route-model"));
    assert_eq!(listed["metadata"]["alpha"]["context_window"], json!(32000));
    assert!(listed["metadata"]["alpha"].get("api_key").is_none());
    assert_eq!(fake.header("authorization"), None);
    assert!(!listed.to_string().contains("cache-secret"));
    fake.finish();

    let mut refused = FakeModels::start(
        401,
        json!({"error": {"message": "do not echo fake-secret"}}),
    );
    let added = post(
        &served,
        "/api/workbench/connection",
        json!({
            "name": "Refused", "config": {"provider": "openai-chat", "api_base": refused.url,
                                           "auth": "none", "model": "refused-model"},
        }),
    );
    assert_eq!(added.status, 200);
    let cid = added.json()["id"].as_str().unwrap().to_owned();
    let failed = post(
        &served,
        "/api/workbench/connection-models",
        json!({"id": cid}),
    );
    assert_eq!(failed.status, 502);
    assert_eq!(failed.json()["code"], json!("discovery_unauthorized"));
    assert!(
        failed.json()["error"]
            .as_str()
            .unwrap()
            .contains("HTTP 401")
    );
    assert!(!failed.text().contains("fake-secret"));
    refused.finish();

    // A custom Responses address with no key and a ChatGPT account saved: plan_signs refuses the
    // sign-in there, so the route answers with no models instead of sending the token or a request.
    let custom = post(
        &served,
        "/api/workbench/connection",
        json!({
            "name": "Custom",
            "config": {"provider": "openai-responses", "api_base": "http://127.0.0.1:1/v1",
                       "api_key_env": "CUSTOM_NO_KEY", "auth": "auto", "model": "custom-model"},
        }),
    );
    assert_eq!(custom.status, 200);
    let cid = custom.json()["id"].as_str().unwrap().to_owned();
    let scoped = post(
        &served,
        "/api/workbench/connection-models",
        json!({"id": cid}),
    );
    assert_eq!(scoped.status, 200, "{}", scoped.text());
    assert_eq!(scoped.json()["models"], json!([]));
    assert_eq!(
        post(
            &served,
            "/api/workbench/connection-models",
            json!({"id": "missing"})
        )
        .status,
        404
    );
}

#[test]
fn skills_route_lists_creates_replaces_and_removes_native_skill_files() {
    let served = Served::with_profile(None);
    assert_eq!(
        served.ask("/api/workbench/skills").json()["items"],
        json!([])
    );
    let created = post(
        &served,
        "/api/workbench/skill",
        json!({
            "name": "release-notes",
            "text": "---\nname: release-notes\ndescription: Write notes\n---\nBody\n",
        }),
    );
    assert_eq!(created.status, 200, "{}", created.text());
    let path = served.home().join("skills/release-notes/SKILL.md");
    assert!(path.is_file());
    let items = served.ask("/api/workbench/skills").json();
    assert_eq!(items["items"][0]["name"], json!("release-notes"));
    assert!(items["items"][0]["text"].as_str().unwrap().contains("Body"));
    assert_eq!(items["items"][0]["path"], json!(path.to_string_lossy()));

    let replaced = post(
        &served,
        "/api/workbench/skills",
        json!({
            "name": "release-notes", "text": "---\nname: release-notes\n---\nNew body\n",
            "replace": true,
        }),
    );
    assert_eq!(replaced.status, 200);
    assert!(fs::read_to_string(&path).unwrap().contains("New body"));

    assert_eq!(
        post(
            &served,
            "/api/workbench/skill",
            json!({"name": "release-notes", "text": "x"})
        )
        .status,
        409
    );
    assert_eq!(
        post(
            &served,
            "/api/workbench/skill",
            json!({"name": "bad name", "text": "x"})
        )
        .status,
        400
    );
    assert_eq!(
        post(
            &served,
            "/api/workbench/skill",
            json!({"name": "empty", "text": ""})
        )
        .status,
        400
    );
    let huge = "x".repeat(1_000_001);
    assert_eq!(
        post(
            &served,
            "/api/workbench/skill",
            json!({"name": "huge", "text": huge})
        )
        .status,
        400
    );
    assert_eq!(
        post(
            &served,
            "/api/workbench/skill",
            json!({"name": "release-notes", "remove": true})
        )
        .status,
        400
    );
    assert_eq!(
        post(
            &served,
            "/api/workbench/skill",
            json!({"name": "release-notes", "remove": true, "confirm": true})
        )
        .status,
        200
    );
    assert!(!path.exists());

    let linked = served.home().join("skills/linked");
    symlink(served.home().join("elsewhere"), &linked).unwrap();
    write_json(&served.home().join("elsewhere/SKILL.md"), &json!({}));
    let oversized = served.home().join("skills/oversized/SKILL.md");
    fs::create_dir_all(oversized.parent().unwrap()).unwrap();
    fs::write(&oversized, "x".repeat(1_000_001)).unwrap();
    let items = served.ask("/api/workbench/skills").json();
    assert_eq!(items["items"], json!([]));
}

#[test]
fn copilot_login_readiness_models_and_logout_use_the_local_runtime() {
    let fixture = copilot_fixture("login");
    let _environment = CopilotEnv::install(&fixture);
    let served = Served::with_profile(None);

    let initial = served.ask("/api/settings").json();
    let copilot = initial["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("copilot"))
        .cloned()
        .unwrap();
    assert_eq!(copilot["present"], json!(false));
    assert_eq!(copilot["runtime"], json!(true));
    assert_eq!(copilot["ready"], json!(false));

    let added = post(
        &served,
        "/api/workbench/connection",
        json!({
            "name": "Copilot",
            "default": true,
            "config": {"provider": "copilot", "auth": "auto", "model": "test-model"},
        }),
    );
    assert_eq!(added.status, 200, "{}", added.text());
    let cid = added.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(served.ask("/api/state").json()["ready"], json!(false));
    let panel = served.ask("/api/settings").json();
    assert_eq!(panel["connection_credential"]["ready"], json!(false));
    assert_eq!(panel["connection_credential"]["source"], json!(""));
    assert_eq!(panel["connection_credential"]["runtime"], json!(true));

    let started = post(&served, "/api/login", json!({"service": "copilot"}));
    assert_eq!(started.status, 200, "{}", started.text());
    let signin = started.json()["signin"].clone();
    assert_eq!(signin["service"], json!("copilot"));
    assert_eq!(signin["url"], json!("https://github.com/login/device"));
    assert_eq!(signin["code"], json!("TEST-CODE"));
    assert_eq!(signin["done"], json!(false));

    let shown = wait_for_signin(&served, true);
    assert_eq!(shown["signin"]["service"], json!("copilot"));
    let copilot = shown["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("copilot"))
        .cloned()
        .unwrap();
    assert_eq!(copilot["present"], json!(true));
    assert_eq!(copilot["source"], json!("sign-in"));
    assert_eq!(copilot["detail"], json!("octocat"));
    assert_eq!(copilot["runtime"], json!(true));
    assert_eq!(copilot["ready"], json!(true));
    assert_eq!(shown["connection_credential"]["ready"], json!(true));
    assert_eq!(shown["connection_credential"]["source"], json!("sign-in"));
    assert_eq!(served.ask("/api/state").json()["ready"], json!(true));

    let listed = post(
        &served,
        "/api/workbench/connection-models",
        json!({"id": cid}),
    );
    assert_eq!(listed.status, 200, "{}", listed.text());
    assert_eq!(
        listed.json()["models"],
        json!(["test-model", "plain-model"])
    );
    assert_eq!(listed.json()["current"], json!("test-model"));

    let methods = captured_methods(&fixture.capture);
    assert!(
        methods.iter().any(|method| method == "models.list"),
        "{methods:?}"
    );
    let captured = fs::read_to_string(&fixture.capture).unwrap();
    for line in captured.lines() {
        let entry: Value = serde_json::from_str(line).unwrap();
        for key in [
            "COPILOT_GITHUB_TOKEN",
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GITHUB_COPILOT_API_TOKEN",
            "COPILOT_PROVIDER_API_KEY",
            "COPILOT_PROVIDER",
            "COPILOT_API_URL",
        ] {
            assert_eq!(
                entry["env"][key],
                Value::Null,
                "{key} leaked to the runtime"
            );
        }
        assert_eq!(
            entry["env"]["COPILOT_HOME"],
            json!(served.home().to_string_lossy())
        );
        assert_eq!(entry["env"]["COPILOT_DISABLE_KEYTAR"], json!("1"));
    }

    let out = post(&served, "/api/logout", json!({"service": "copilot"}));
    assert_eq!(out.status, 200, "{}", out.text());
    let after = served.ask("/api/settings").json();
    assert_eq!(
        after["signin"],
        json!({"url": null, "error": null, "done": null, "code": null, "service": null})
    );
    let copilot = after["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("copilot"))
        .cloned()
        .unwrap();
    assert_eq!(copilot["present"], json!(false));
    assert_eq!(copilot["ready"], json!(false));
    assert_eq!(after["connection_credential"]["ready"], json!(false));
    assert_eq!(served.ask("/api/state").json()["ready"], json!(false));
}

#[test]
fn copilot_login_and_logout_are_gated_on_the_official_runtime() {
    let _environment = CopilotEnv::without_runtime();
    let empty = tempfile::tempdir().unwrap();
    // Keep the host's real SDK cache from satisfying the gate.
    unsafe { std::env::set_var("COPILOT_CLI_EXTRACT_DIR", empty.path()) };
    let served = Served::with_profile(None);

    let login = post(&served, "/api/login", json!({"service": "copilot"}));
    assert_eq!(login.status, 200, "{}", login.text());
    let signin = login.json()["signin"].clone();
    assert_eq!(signin["service"], json!("copilot"));
    assert_eq!(signin["done"], Value::Null);
    let error = signin["error"].as_str().unwrap();
    assert!(error.contains("official GitHub Copilot runtime"), "{error}");
    assert!(error.contains("COPILOT_CLI_PATH"), "{error}");

    let logout = post(&served, "/api/logout", json!({"service": "copilot"}));
    assert_eq!(logout.status, 400);
    assert!(
        logout.json()["error"]
            .as_str()
            .unwrap()
            .contains("official GitHub Copilot runtime")
    );

    let shown = served.ask("/api/settings").json();
    let copilot = shown["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("copilot"))
        .cloned()
        .unwrap();
    assert_eq!(copilot["runtime"], json!(false));
    assert_eq!(copilot["ready"], json!(false));
    assert_eq!(copilot["present"], json!(false));
}

#[test]
fn copilot_logout_cancels_a_device_flow_that_is_still_waiting() {
    let fixture = copilot_fixture("login-delay");
    let _environment = CopilotEnv::install(&fixture);
    let served = Served::with_profile(None);

    let started = post(&served, "/api/login", json!({"service": "copilot"}));
    assert_eq!(started.status, 200, "{}", started.text());
    let signin = started.json()["signin"].clone();
    assert_eq!(signin["url"], json!("https://github.com/login/device"));
    assert_eq!(signin["code"], json!("TEST-CODE"));

    let out = post(&served, "/api/logout", json!({"service": "copilot"}));
    assert_eq!(out.status, 200, "{}", out.text());
    let cancelled = wait_for_signin(&served, false);
    assert_eq!(cancelled["signin"]["service"], json!("copilot"));
    assert_eq!(cancelled["signin"]["error"], json!("Sign-in cancelled."));
    assert_eq!(cancelled["signin"]["url"], Value::Null);
    assert_eq!(cancelled["signin"]["code"], Value::Null);
    assert_eq!(cancelled["signin"]["done"], Value::Null);

    std::thread::sleep(Duration::from_millis(600));
    let settled = served.ask("/api/settings").json();
    assert_eq!(settled["signin"]["error"], json!("Sign-in cancelled."));
    assert_eq!(settled["signin"]["done"], Value::Null);
    let copilot = settled["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("copilot"))
        .cloned()
        .unwrap();
    assert_eq!(copilot["present"], json!(false));
    assert_eq!(copilot["ready"], json!(false));
    let methods = captured_methods(&fixture.capture);
    assert!(
        methods
            .iter()
            .any(|method| method == "session.accounts.login.advance"),
        "{methods:?}"
    );
}
